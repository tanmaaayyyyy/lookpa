//! The client against the real Python brain with the scripted fake model
//! (`fake:demo`), over a loopback WebSocket. Fake OS backends: nothing on
//! this machine is captured or touched.
//!
//! Runs when FREEFALL_PYTHON points at a Python with the brain installed
//! (`make test-clients` sets it); skipped otherwise.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use freefall_client_core::protocol::{BrainEvent, Mode};
use freefall_client_core::safety::ConfirmPolicy;
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};

struct FakeBrain {
    child: Child,
    url: String,
}

impl Drop for FakeBrain {
    fn drop(&mut self) {
        drop(self.child.stdin.take()); // the script exits when stdin closes
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn repo() -> PathBuf {
    // No canonicalize: on Windows it yields a \\?\ path some tools reject.
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn brain() -> Option<FakeBrain> {
    brain_with(&[])
}

fn brain_with(extra: &[&str]) -> Option<FakeBrain> {
    brain_full(extra, None)
}

/// The fake brain, started with `token` as its owner token (as a launcher does).
fn brain_with_token(token: Option<&str>) -> Option<FakeBrain> {
    brain_full(&[], token)
}

fn brain_full(extra: &[&str], token: Option<&str>) -> Option<FakeBrain> {
    let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
        eprintln!("skipped: set FREEFALL_PYTHON to a Python with the brain installed");
        return None;
    };
    let root = repo();
    let data = root.join(".scratch/fake-brain");
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(python)
        .arg(root.join("clients/scripts/fake_brain.py"))
        .arg("--data-dir")
        .arg(&data)
        .args(extra)
        .current_dir(&root)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        // Only the token given here: never one from the test's environment.
        .env_remove("FREEFALL_OWNER_TOKEN")
        .envs(token.map(|t| ("FREEFALL_OWNER_TOKEN", t)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"));
    Some(FakeBrain {
        child,
        url: format!("ws://127.0.0.1:{port}/v1/session"),
    })
}

fn run_demo(c: &mut Client<WsTransport>) {
    c.capture_once().unwrap();
    c.send_text("show me a dry run").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = Instant::now();
    while Instant::now() < deadline {
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100)).unwrap()
            && t.state == "done"
        {
            return;
        }
        if last.elapsed() > Duration::from_millis(500) {
            c.capture_once().unwrap();
            last = Instant::now();
        }
    }
    panic!("task did not finish: results {:?} log {:?}", c.results, c.log);
}

#[test]
fn dry_run_demo_with_the_real_brain_posts_nothing() {
    let Some(b) = brain() else { return };
    let (backends, h) = fakes::backends(None);
    let t = WsTransport::connect(&b.url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(ClientConfig::new("freefall-test/0.1"), t, backends);
    let created = c.start(Duration::from_secs(5)).unwrap();
    assert_eq!(created.brain, "freefall/0.2");
    run_demo(&mut c);
    let lines: Vec<&str> = c.results.iter().map(|r| r.cmd_id.as_str()).collect();
    assert!(c.results.len() >= 4, "{lines:?}");
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    let click = c.results.iter().find(|r| {
        r.observed
            .as_ref()
            .is_some_and(|o| o["planned"].to_string().contains("mouse_down"))
    });
    assert!(click.is_some(), "the demo click was planned: {:?}", c.results);
    assert!(c.said.iter().any(|s| s.contains("dry run")), "{:?}", c.said);
    assert!(h.posted.borrow().is_empty(), "dry-run posts nothing");
}

#[test]
fn runner_distinguishes_a_connection_check_from_an_unfinished_request() {
    use freefall_client_core::runner::{Args, parse_args, run};

    let Some(b) = brain() else { return };
    let mut args = parse_args(&["--fake".into(), "--brain".into(), b.url.clone()]).unwrap();
    let request = |args: &Args| run("freefall-test/0.1", args, fakes::backends(None).0);
    args.seconds = 0;
    assert!(request(&args).is_ok());
    args.text = Some("show me a dry run".into());
    assert_eq!(request(&args).unwrap_err(), "timed out before the task ended");

    // A typed click has no pointer. The brain stops this instant task before it can act.
    args.text = Some("click".into());
    args.seconds = 5;
    // The client shows the brain's reason, not only "task stopped".
    let err = request(&args).unwrap_err();
    assert!(err.starts_with("task stopped: "), "{err}");
    assert!(err.contains("click"), "{err}");
}

#[test]
fn a_bare_run_says_it_was_a_connection_check() {
    // No --text used to print only the session line and exit 0 (#793).
    let Some(b) = brain() else { return };
    let args: Vec<String> = ["--fake", "--brain", &b.url].iter().map(|s| s.to_string()).collect();
    let a = freefall_client_core::runner::parse_args(&args).unwrap();
    let out = freefall_client_core::runner::run("freefall-test/0.1", &a, fakes::backends(None).0).unwrap();
    assert!(
        out.iter().any(|l| l == freefall_client_core::runner::NO_SCREEN_SENT),
        "{out:?}"
    );
    // No request, no frame: nothing was captured.
    assert!(
        !out.iter().any(|l| l.starts_with("capture") || l.contains("frame")),
        "{out:?}"
    );
}

#[test]
fn a_refused_first_capture_leaves_a_line() {
    // Private mode with no window of the bound app: the run used to exit 0
    // and say nothing (#793).
    let Some(b) = brain() else { return };
    let args: Vec<String> = [
        "--fake",
        "--brain",
        &b.url,
        "--private",
        "FakeApp",
        "--text",
        "hi",
        "--seconds",
        "2",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let a = freefall_client_core::runner::parse_args(&args).unwrap();
    // backends(None): the bound app has no window, so the plan refuses.
    // The task itself may time out; its lines are printed either way.
    let mut out = Vec::new();
    let _ = freefall_client_core::runner::run_with_output(
        "freefall-test/0.1",
        &a,
        fakes::backends(None).0,
        freefall_client_core::runner::RunHooks::fake(),
        |l| out.push(l),
    );
    assert!(out.iter().any(|l| l == "first capture sent no frame"), "{out:?}");
    assert!(out.iter().any(|l| l == "capture: no frame: NoTargetWindow"), "{out:?}");
}

#[test]
fn runner_takes_the_largest_seconds_without_overflowing() {
    // --seconds is a budget, not a deadline added to Instant::now().
    let Some(b) = brain() else { return };
    let args: Vec<String> = ["--fake", "--brain", &b.url, "--text", "show me a dry run"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut a = freefall_client_core::runner::parse_args(&args).unwrap();
    a.seconds = u64::MAX;
    let out = freefall_client_core::runner::run("freefall-test/0.1", &a, fakes::backends(None).0).unwrap();
    assert!(out.iter().any(|l| l.starts_with("say: ")), "{out:?}");
}

#[test]
fn the_binaries_runner_finishes_the_demo() {
    let Some(b) = brain() else { return };
    let args: Vec<String> = [
        "--fake",
        "--brain",
        &b.url,
        "--text",
        "show me a dry run",
        "--seconds",
        "20",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let a = freefall_client_core::runner::parse_args(&args).unwrap();
    let out = freefall_client_core::runner::run("freefall-test/0.1", &a, fakes::backends(None).0).unwrap();
    assert!(out[0].starts_with("session s_"), "{out:?}");
    assert!(out.iter().any(|l| l.starts_with("say: ")), "{out:?}");
    assert!(
        !out.iter().any(|l| l.contains("ok=false") || l.contains("timed out")),
        "{out:?}"
    );
}

#[test]
fn the_runner_stops_on_escape_twice_from_the_monitor() {
    let Some(b) = brain() else { return };
    let args: Vec<String> = [
        "--fake",
        "--brain",
        &b.url,
        "--text",
        "show me a dry run",
        "--seconds",
        "20",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let a = freefall_client_core::runner::parse_args(&args).unwrap();
    // The user presses Esc twice on the monitor's second poll.
    let mut polls = 0;
    let esc = |t| freefall_client_core::safety::UserEvent {
        kind: freefall_client_core::safety::UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    let hooks = freefall_client_core::runner::RunHooks {
        target: freefall_client_core::runner::FAKE_TARGET,
        consent: None,
        owner_token: None,
        user_events: Box::new(move || {
            polls += 1;
            if polls == 2 { vec![esc(1.0), esc(1.3)] } else { vec![] }
        }),
        confirm: None,
        asker: None,
        overlay: None,
    };
    let out = freefall_client_core::runner::run_with("freefall-test/0.1", &a, fakes::backends(None).0, hooks).unwrap();
    assert!(out.iter().any(|l| l == "stopped: Esc pressed twice"), "{out:?}");
    assert!(!out.iter().any(|l| l.contains("timed out")), "{out:?}");
}

#[test]
fn private_background_demo_with_the_real_brain_stays_on_the_target() {
    let Some(b) = brain() else { return };
    let (backends, h) = fakes::backends(Some(APP));
    h.tree.borrow_mut().push(AxNode {
        role: "button".into(),
        title: Some("Search".into()),
        enabled: true,
        owner: Some(APP),
        rect: [600, 300, 80, 30],
        ..Default::default()
    });
    // The text field the demo clicks before it types.
    h.tree.borrow_mut().push(AxNode {
        role: "field".into(),
        title: Some("Message".into()),
        enabled: true,
        owner: Some(APP),
        rect: [540, 340, 200, 40],
        ..Default::default()
    });
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    // This client reports no keyboard focus and cannot approve (Deny). The
    // demo clicks the text field under (640, 360) and types a phrase with
    // spaces: the click names the focus (a "field"), so nothing asks.
    assert_eq!(cfg.confirm, ConfirmPolicy::Deny);
    let t = WsTransport::connect(&b.url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(cfg, t, backends);
    c.start(Duration::from_secs(5)).unwrap();
    run_demo(&mut c);
    assert!(!c.log.iter().any(|l| l.starts_with("confirm ")), "{:?}", c.log);
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    let posted = h.posted.borrow();
    assert!(!posted.is_empty(), "background input went to the fake target");
    assert!(posted.iter().all(|(m, _)| *m == Mode::Background));
    assert!(h.ax_reads.borrow().iter().all(|r| *r == APP));
    assert!(!c.log.iter().any(|l| l.starts_with("brain error")), "{:?}", c.log);
}

#[test]
fn push_to_talk_reaches_the_real_brain_and_becomes_a_task() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use freefall_client_core::fakes::FakeMicrophone;
    use freefall_client_core::voice::{TalkEdge, VoiceIo, VoiceState, run_voice};

    let Some(b) = brain() else { return };
    let (backends, h) = fakes::backends(None);
    let t = WsTransport::connect(&b.url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(ClientConfig::new("freefall-test/0.1"), t, backends);
    c.start(Duration::from_secs(5)).unwrap();
    c.capture_once().unwrap();
    // A 440 Hz tone, loud enough for the brain's speech check;
    // its speech-to-text is `fake:search`, so the request is "search". Down,
    // three ticks and the release take five 0.1 s batches: 0.5 s is sent.
    let tone: Vec<i16> = (0..24_000)
        .map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / 24_000.0).sin() * 8_000.0) as i16)
        .collect();
    let mic = FakeMicrophone {
        batches: tone.chunks(2_400).map(<[i16]>::to_vec).collect(),
        ..Default::default()
    };
    let mut talk = vec![vec![TalkEdge::Down], vec![], vec![], vec![], vec![TalkEdge::Up]].into_iter();
    let states = Rc::new(RefCell::new(Vec::<VoiceState>::new()));
    let badge = states.clone();
    let io = VoiceIo {
        talk: Box::new(move || talk.next().unwrap_or_default()),
        mic: Box::new(mic),
        key_name: "Right Ctrl".into(),
        show: Box::new(move |state| badge.borrow_mut().push(state)),
        heard: Box::new(|_| {}),
    };
    let lines = Rc::new(RefCell::new(Vec::<String>::new()));
    let seen = lines.clone();
    let deadline = Instant::now() + Duration::from_secs(20);
    let done = move || !seen.borrow().iter().any(|l| l == "task done: search") && Instant::now() < deadline;
    let out = lines.clone();
    run_voice(&mut c, io, done, move |l| out.borrow_mut().push(l)).unwrap();
    let lines = lines.borrow();
    assert!(lines.iter().any(|l| l == "task done: search"), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("sent 0.5 s of audio, transcribing (loudest ")),
        "{lines:?}"
    );
    // The badge: listening (the 440 Hz tone is loud), transcribing, working, hidden.
    let states = states.borrow();
    let at = |want: fn(&VoiceState) -> bool| states.iter().position(want);
    let listening = at(|s| matches!(s, VoiceState::Listening { level } if *level >= 5));
    let transcribing = at(|s| *s == VoiceState::Transcribing);
    let working = at(|s| *s == VoiceState::Working);
    assert!(
        listening < transcribing && transcribing < working && listening.is_some(),
        "{states:?}"
    );
    assert_eq!(states.last(), Some(&VoiceState::Idle), "{states:?}");
    assert!(
        c.results.len() >= 4 && c.results.iter().all(|r| r.ok),
        "{:?}",
        c.results
    );
    assert!(h.posted.borrow().is_empty(), "dry-run posts nothing");
}

/// Live against the real brain with its scripted live model: two utterances
/// in, planned dry-run actions out, nothing touched, a clean end.
#[test]
fn live_with_the_real_brain_acts_on_speech_and_stops_itself() {
    use freefall_client_core::fakes::FakeMicrophone;
    use freefall_client_core::live::LiveConfig;
    use freefall_client_core::openmic::OpenMicIo;
    use freefall_client_core::runner::{OpenMic, RunHooks, parse_args, run_open_mic_with_output};

    let Some(b) = brain() else { return };
    let mut a = parse_args(&["--live", "--live-consent", "--brain", &b.url].map(String::from)).unwrap();
    a.open_mic = Some(OpenMic::Live(LiveConfig {
        provider: "fake:fixture".into(),
        idle: Duration::from_secs(2),
        ..Default::default()
    }));
    let (backends, h) = fakes::backends(None);
    let loud: Vec<i16> = (0..480).map(|i| if i / 60 % 2 == 0 { 6000 } else { -6000 }).collect();
    let quiet = vec![0i16; 480];
    let batches = [vec![quiet.clone(); 20], vec![loud; 40], vec![quiet; 200]].concat();
    let mic = FakeMicrophone {
        batches: batches.into(),
        ..Default::default()
    };
    let open = mic.open.clone();
    let io = OpenMicIo {
        mic: Box::new(mic),
        mute_presses: Box::new(|| 0),
        mute_key: "F9".into(),
        show: Box::new(|_| {}),
        heard: Box::new(|_| {}),
    };
    let mut lines = Vec::new();
    run_open_mic_with_output("freefall-test/0.1", &a, backends, RunHooks::fake(), io, None, |l| {
        lines.push(l)
    })
    .unwrap();
    let has = |text: &str| lines.iter().any(|l| l.contains(text));
    assert!(has("LIVE is on") && has("you: (utterance 1)"), "{lines:?}");
    assert!(has("nothing happened for 2 s"), "{lines:?}");
    assert!(!*open.borrow() && h.posted.borrow().is_empty());
}

/// The brain itself refuses to stream while speech is set to stay on the PC.
#[test]
fn live_is_refused_by_a_brain_that_keeps_speech_on_this_pc() {
    let Some(b) = brain_with(&["--stt", "parakeet:v3"]) else {
        return;
    };
    let (backends, _) = fakes::backends(None);
    let t = WsTransport::connect(&b.url, Duration::from_secs(5)).unwrap();
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.live = true;
    let mut c = Client::new(cfg, t, backends);
    c.start(Duration::from_secs(5)).unwrap();
    assert!(c.voice_local, "hands-free may run here");
    let spec = freefall_client_core::live::DEFAULT_PROVIDER;
    c.live_start(spec, true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(BrainEvent::LiveState(l)) = c.pump(Duration::from_millis(50)).unwrap() {
            assert!(!l.on);
            let why = freefall_client_core::live::explain(&l.error.unwrap(), spec);
            assert!(why.contains("keeps your voice on this PC"), "{why}");
            return;
        }
    }
    panic!("no live.state");
}

/// Real speech through the whole hands-free path: a WAV (24 kHz mono) of "show
/// me a dry run", "stop" and "yes" through the detector and the on-device
/// recognizer. Runs only when FREEFALL_SPEECH_WAV names the file and the
/// speech model is installed.
#[test]
fn hands_free_understands_recorded_speech_on_this_pc() {
    use freefall_client_core::fakes::FakeMicrophone;
    use freefall_client_core::openmic::OpenMicIo;
    use freefall_client_core::runner::{RunHooks, parse_args, run_open_mic_with_output};
    use freefall_client_core::safety::{UserEvent, UserEventKind};

    let Ok(wav) = std::env::var("FREEFALL_SPEECH_WAV") else {
        return;
    };
    let Some(b) = brain_with(&["--stt", "parakeet:v3"]) else {
        return;
    };
    let began = Instant::now();
    let samples: Vec<i16> = std::fs::read(wav).unwrap()[44..]
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let batches: Vec<Vec<i16>> = samples.chunks(480).map(<[i16]>::to_vec).collect();
    let a = parse_args(&["--hands-free", "--brain", &b.url].map(String::from)).unwrap();
    let io = OpenMicIo {
        mic: Box::new(FakeMicrophone {
            batches: batches.into(),
            ..Default::default()
        }),
        mute_presses: Box::new(|| 0),
        mute_key: "F9".into(),
        show: Box::new(move |s| println!("{:.1} {}", began.elapsed().as_secs_f32(), s.label("F9"))),
        heard: Box::new(|_| {}),
    };
    // Esc twice ends the run after the recording and some time to transcribe.
    let end = Instant::now() + Duration::from_secs(24);
    let mut hooks = RunHooks::fake();
    hooks.user_events = Box::new(move || {
        let esc = |t| UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            tag: 0,
            t,
        };
        if Instant::now() >= end {
            vec![esc(1.0), esc(1.2)]
        } else {
            vec![]
        }
    });
    let mut lines = Vec::new();
    run_open_mic_with_output("freefall-test/0.1", &a, fakes::backends(None).0, hooks, io, None, |l| {
        println!("{l}");
        lines.push(l);
    })
    .unwrap();
    let heard = lines.join("\n").to_lowercase();
    assert!(heard.contains("dry run"), "{heard}");
}

#[test]
fn the_brain_this_launch_started_proves_its_owner_token_before_any_frame() {
    use freefall_client_core::owner::{self, Listener};
    use freefall_client_core::runner::{RunHooks, parse_args, run_with_output};

    let token = owner::random_hex().unwrap();
    let Some(b) = brain_with_token(Some(&token)) else {
        return;
    };
    let addr = freefall_client_core::transport::loopback_addr(&b.url).unwrap();
    assert_eq!(owner::listener(addr, Duration::from_secs(1)), Listener::Freefall);

    let a = parse_args(&[
        "--fake".into(),
        "--brain".into(),
        b.url.clone(),
        "--text".into(),
        "show me a dry run".into(),
    ])
    .unwrap();
    let hooks = |token: Option<String>| RunHooks {
        owner_token: token,
        ..RunHooks::fake()
    };
    let mut out = Vec::new();
    run_with_output(
        "freefall-test/0.1",
        &a,
        fakes::backends(None).0,
        hooks(Some(token)),
        |l| out.push(l),
    )
    .unwrap();
    assert!(out.iter().any(|l| l.starts_with("brain verified")), "{out:?}");

    // The wrong token: the brain cannot prove it, so the run stops before any frame.
    let (backends, h) = fakes::backends(None);
    let err = run_with_output(
        "freefall-test/0.1",
        &a,
        backends,
        hooks(Some(owner::random_hex().unwrap())),
        |_| {},
    )
    .unwrap_err();
    // The brain closes a session that does not prove its token, with a reason
    // the client turns into plain words: another Freefall owns that brain.
    assert_eq!(err, freefall_client_core::session::ANOTHER_FREEFALL);
    assert_eq!(*h.grabs.borrow(), 0, "nothing captured");

    // A second launch without a token (a second Start menu entry or AppImage
    // while the first brain runs): the same plain words and exit code 3, not a
    // minute of waiting for a brain that cannot get the port.
    let (backends, h) = fakes::backends(None);
    let err = run_with_output("freefall-test/0.1", &a, backends, hooks(None), |_| {}).unwrap_err();
    assert_eq!(err, freefall_client_core::session::ANOTHER_FREEFALL);
    assert_eq!(freefall_client_core::runner::exit_code(Err(err)), 3);
    assert_eq!(*h.grabs.borrow(), 0, "nothing captured");
}

#[test]
fn a_brain_this_launch_did_not_start_is_named_unverified() {
    let Some(b) = brain() else { return };
    let a = freefall_client_core::runner::parse_args(&["--fake".into(), "--brain".into(), b.url.clone()]).unwrap();
    let out = freefall_client_core::runner::run("freefall-test/0.1", &a, fakes::backends(None).0).unwrap();
    assert!(
        out.iter()
            .any(|l| l == &format!("{} at {}", freefall_client_core::runner::NOT_VERIFIED, b.url)),
        "{out:?}"
    );
}
