//! Hands-free and Live against an in-memory brain: synthetic audio in, the
//! frames, events, badge and speaker out. No device, no network.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use freefall_client_core::fakes::{self, FakeAsker, FakeMicrophone, FakeSpeaker};
use freefall_client_core::live::{LiveConfig, run_live};
use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::openmic::{Doing, MicState, OpenMicIo, OpenMicState, run_hands_free};
use freefall_client_core::protocol::{encode, ev};
use freefall_client_core::safety::{UserEvent, UserEventKind};
use freefall_client_core::session::{Client, ClientConfig};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use serde_json::{Value, json};

const LONG: Duration = Duration::from_secs(600);

struct Rig {
    c: Client<MemTransport>,
    brain: Rc<RefCell<Brain>>,
    asker: FakeAsker,
    shown: Rc<RefCell<Vec<OpenMicState>>>,
    mute: Rc<RefCell<u32>>,
    keys: Rc<RefCell<Vec<UserEvent>>>,
}

/// The brain end: what it got, and a way to talk back.
struct Brain {
    t: MemTransport,
    got: Vec<String>,
    audio: Vec<i16>,
    replies: Vec<Value>,
    seq: u32,
}

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        self.seq += 1;
        let text = encode(kind, Some("s_1"), 1.0, u64::from(self.seq), &data);
        self.t.send_text(text).unwrap();
    }

    fn voice(&mut self, samples: &[i16]) {
        self.seq += 1;
        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.t
            .send_binary(media::encode(MediaKind::VoiceOut, 1.0, self.seq, &pcm))
            .unwrap();
    }

    fn read(&mut self) {
        while let Ok(Some(m)) = self.t.recv(Duration::ZERO) {
            match m {
                Incoming::Binary(b) => {
                    let (kind, _, _, payload) = media::decode(&b).unwrap();
                    if kind == MediaKind::AudioIn {
                        self.got.push("audio".into());
                        self.audio
                            .extend(payload.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])));
                    }
                }
                Incoming::Text(t) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    let kind = v["type"].as_str().unwrap().to_string();
                    if kind == ev::CONFIRM_REPLY {
                        self.replies.push(v["data"].clone());
                    }
                    self.got.push(kind);
                }
                Incoming::Closed => break,
            }
        }
    }

    fn count(&self, kind: &str) -> usize {
        self.got.iter().filter(|k| *k == kind).count()
    }
}

fn rig(live: bool, voice_local: bool) -> Rig {
    let (transport, brain) = mem_pair();
    let (backends, _) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-windows/test");
    cfg.live = live;
    let mut c = Client::new(cfg, transport, backends);
    let mut brain = Brain {
        t: brain,
        got: vec![],
        audio: vec![],
        replies: vec![],
        seq: 0,
    };
    brain.say(
        ev::SESSION_CREATED,
        json!({"session": "s_1", "brain": "test", "voice_local": voice_local}),
    );
    c.start(Duration::from_secs(1)).unwrap();
    c.capture_once().unwrap();
    let asker = FakeAsker::default();
    c.set_asker(Box::new(asker.clone()));
    let keys: Rc<RefCell<Vec<UserEvent>>> = Rc::default();
    let k = keys.clone();
    c.set_user_monitor(Box::new(move || k.take()));
    Rig {
        c,
        brain: Rc::new(RefCell::new(brain)),
        asker,
        shown: Rc::default(),
        mute: Rc::default(),
        keys,
    }
}

impl Rig {
    fn io(&self, mic: FakeMicrophone) -> OpenMicIo {
        let (shown, mute) = (self.shown.clone(), self.mute.clone());
        OpenMicIo {
            mic: Box::new(mic),
            mute_presses: Box::new(move || mute.take()),
            mute_key: "Ctrl+Shift+F9".into(),
            show: Box::new(move |s| shown.borrow_mut().push(s.clone())),
            heard: Box::new(|_| {}),
        }
    }

    /// Run `step(tick, brain)` before every turn of the loop, for `ticks` turns.
    fn script(&self, ticks: usize, mut step: impl FnMut(usize, &mut Brain) + 'static) -> Box<dyn FnMut() -> bool> {
        let brain = self.brain.clone();
        let mut n = 0;
        Box::new(move || {
            let mut b = brain.borrow_mut();
            b.read();
            step(n, &mut b);
            n += 1;
            n <= ticks
        })
    }
}

fn tone(ms: usize, amplitude: i16) -> Vec<i16> {
    (0..24 * ms)
        .map(|i| if i / 60 % 2 == 0 { amplitude } else { -amplitude })
        .collect()
}

/// One 20 ms batch per turn: quiet, `speech_ms` of sound, then quiet.
fn utterance(speech_ms: usize) -> Vec<Vec<i16>> {
    let all = [tone(300, 20), tone(speech_ms, 6000), tone(1000, 20)].concat();
    all.chunks(480).map(<[i16]>::to_vec).collect()
}

fn mic(batches: Vec<Vec<i16>>) -> FakeMicrophone {
    FakeMicrophone {
        batches: VecDeque::from(batches),
        ..Default::default()
    }
}

fn esc_twice() -> Vec<UserEvent> {
    [5.0, 5.2]
        .map(|t| UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            tag: 0,
            t,
        })
        .to_vec()
}

#[test]
fn speaking_is_enough_and_silence_sends_nothing() {
    let mut r = rig(false, true);
    let m = mic([utterance(600), utterance(600)].concat());
    let (open, starts) = (m.open.clone(), m.starts.clone());
    let io = r.io(m);
    let go = r.script(200, |_, _| {});
    run_hands_free(&mut r.c, io, LONG, go, |_| {}).unwrap();
    let mut b = r.brain.borrow_mut();
    b.read();
    assert_eq!(b.count(ev::INPUT_AUDIO_END), 2, "{:?}", b.got);
    let seconds = b.audio.len() as f32 / 24_000.0;
    // Speech, its lead-in and the pause that ended it; not the quiet between.
    assert!((1.2..=3.6).contains(&seconds), "{seconds} s sent of 3.8");
    let end = b.got.iter().position(|k| k == ev::INPUT_AUDIO_END).unwrap();
    assert!(b.got[..end].iter().any(|k| k == ev::FRAME_META), "a fresh screen");
    assert_eq!(*starts.borrow(), 1, "one open microphone");
    assert!(!*open.borrow(), "closed at the end");
    let shown = r.shown.borrow();
    assert!(shown.iter().any(|s| matches!(s.mic, MicState::Hearing { .. })));
    assert!(shown.iter().any(|s| s.doing == Doing::Transcribing));
}

#[test]
fn an_open_microphone_never_goes_to_a_cloud_transcriber() {
    let mut r = rig(false, false);
    let m = mic(utterance(600));
    let starts = m.starts.clone();
    let io = r.io(m);
    let e = run_hands_free(&mut r.c, io, LONG, || true, |_| {}).unwrap_err();
    assert!(e.contains("--stt parakeet:v3"), "{e}");
    assert_eq!(*starts.borrow(), 0, "refused before it opens");
}

#[test]
fn a_spoken_yes_is_only_audio_and_the_key_answers() {
    let mut r = rig(false, true);
    let answer = r.asker.answer.clone();
    let ask = json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "send the mail", "countdown_s": 15.0});
    let io = r.io(mic(utterance(500)));
    let go = r.script(120, move |n, b| {
        if n == 2 {
            b.say(ev::CONFIRM_REQUEST, ask.clone());
        }
        if n == 110 {
            assert_eq!(b.count(ev::INPUT_AUDIO_END), 1, "the speech went to the brain");
            assert!(b.replies.is_empty(), "and answered nothing");
            *answer.borrow_mut() = Some(true);
        }
    });
    run_hands_free(&mut r.c, io, LONG, go, |_| {}).unwrap();
    let mut b = r.brain.borrow_mut();
    b.read();
    assert_eq!(b.replies.len(), 1);
    assert_eq!(b.replies[0]["approved"], true, "the key did");
    assert_eq!(*r.asker.asked.borrow(), ["send the mail"]);
}

#[test]
fn a_spoken_stop_withdraws_the_question_and_esc_twice_refuses_it() {
    for spoken in [true, false] {
        let mut r = rig(false, true);
        let keys = r.keys.clone();
        let ask = json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "delete it", "countdown_s": 15.0});
        let io = r.io(mic(vec![]));
        let go = r.script(20, move |n, b| match n {
            1 => b.say(ev::CONFIRM_REQUEST, ask.clone()),
            8 if spoken => b.say(ev::LABEL_UPDATED, json!({"label": "Listening"})),
            8 => *keys.borrow_mut() = esc_twice(),
            _ => {}
        });
        run_hands_free(&mut r.c, io, LONG, go, |_| {}).unwrap();
        let mut b = r.brain.borrow_mut();
        b.read();
        assert_eq!(b.replies.len(), 1, "spoken={spoken} {:?}", b.got);
        assert_eq!(b.replies[0]["approved"], false);
        assert_eq!(*r.asker.closed.borrow(), [false]);
        assert_eq!(r.c.stopped(), !spoken);
    }
}

#[test]
fn an_utterance_the_brain_was_too_busy_for_is_sent_again() {
    let mut r = rig(false, true);
    let io = r.io(mic(utterance(500)));
    let mut told = false;
    let go = r.script(130, move |_, b| {
        if !told && b.count(ev::INPUT_AUDIO_END) == 1 {
            told = true;
            b.say(
                ev::ERROR,
                json!({"code": "audio_busy", "message": "still transcribing"}),
            );
        }
    });
    let mut lines = vec![];
    run_hands_free(&mut r.c, io, LONG, go, |l| lines.push(l)).unwrap();
    let mut b = r.brain.borrow_mut();
    b.read();
    assert_eq!(b.count(ev::INPUT_AUDIO_END), 2, "it may have been the stop");
    assert!(!lines.iter().any(|l| l.contains("still transcribing")), "{lines:?}");
}

#[test]
fn mute_closes_the_device_and_forgets_half_a_sentence() {
    let mut r = rig(false, true);
    let m = mic([tone(300, 20), tone(3000, 6000)]
        .concat()
        .chunks(480)
        .map(<[i16]>::to_vec)
        .collect());
    let (open, mute) = (m.open.clone(), r.mute.clone());
    let io = r.io(m);
    let go = r.script(60, move |n, _| {
        if n == 40 {
            *mute.borrow_mut() = 1;
        }
        if n > 42 {
            assert!(!*open.borrow(), "the device itself is closed");
        }
    });
    run_hands_free(&mut r.c, io, LONG, go, |_| {}).unwrap();
    let mut b = r.brain.borrow_mut();
    b.read();
    assert_eq!(b.count(ev::INPUT_AUDIO_END), 0);
    assert_eq!(b.count(ev::INPUT_NACK), 1, "the brain drops what it heard");
    assert_eq!(r.shown.borrow().last().unwrap().mic, MicState::Muted);
}

#[test]
fn a_forgotten_microphone_turns_itself_off() {
    let mut r = rig(false, true);
    let io = r.io(mic(vec![]));
    let go = r.script(20, |_, _| {});
    let mut lines = vec![];
    run_hands_free(&mut r.c, io, Duration::from_millis(60), go, |l| lines.push(l)).unwrap();
    assert!(lines.iter().any(|l| l.contains("nothing was said")), "{lines:?}");
    assert_eq!(r.shown.borrow().last().unwrap().mic, MicState::Muted);
}

fn live_cfg() -> LiveConfig {
    LiveConfig {
        provider: "fake:fixture".into(),
        ..Default::default()
    }
}

fn on() -> Value {
    json!({"on": true, "provider": "fake:fixture", "fps": 1.0, "audio_rate": 24000})
}

#[test]
fn live_streams_plays_the_reply_and_ends_at_its_limit() {
    let mut r = rig(true, false);
    let m = mic(vec![tone(20, 3000); 60]);
    let (open, starts) = (m.open.clone(), m.starts.clone());
    let io = r.io(m);
    let speaker = FakeSpeaker::default();
    let go = r.script(1000, move |n, b| match n {
        0 | 1 => assert_eq!(*starts.borrow(), 0, "nothing is recorded before it is on"),
        2 => {
            assert_eq!(b.count(ev::LIVE_START), 1);
            b.say(ev::LIVE_STATE, on());
        }
        20 => b.voice(&[7; 480]),
        _ => {}
    });
    let cfg = LiveConfig {
        max: Duration::from_millis(1500),
        ..live_cfg()
    };
    let mut lines = vec![];
    run_live(&mut r.c, io, Some(Box::new(speaker.clone())), &cfg, go, |l| {
        lines.push(l)
    })
    .unwrap();
    let mut b = r.brain.borrow_mut();
    b.read();
    assert!(b.count("audio") >= 20, "continuous audio");
    assert!(b.count(ev::FRAME_META) >= 2, "about a frame a second");
    assert_eq!(b.count(ev::LIVE_STOP), 1);
    assert_eq!(*speaker.played.borrow(), vec![7; 480]);
    assert!(!*open.borrow());
    assert!(lines.last().unwrap().contains("LIVE ended after 0:01"), "{lines:?}");
    let shown = r.shown.borrow();
    assert!(
        !shown.is_empty() && shown.iter().all(|s| s.live.is_some()),
        "always says LIVE"
    );
}

#[test]
fn live_without_a_key_opens_no_microphone_and_says_what_is_missing() {
    let mut r = rig(true, false);
    let m = mic(vec![]);
    let starts = m.starts.clone();
    let io = r.io(m);
    let go = r.script(100, |n, b| {
        if n == 1 {
            b.say(
                ev::LIVE_STATE,
                json!({"on": false, "error": "ProviderError: no Gemini API key (set GEMINI_API_KEY)"}),
            );
        }
    });
    let cfg = LiveConfig::default();
    let e = run_live(&mut r.c, io, None, &cfg, go, |_| {}).unwrap_err();
    assert!(
        e.contains("GEMINI_API_KEY is not set") && e.contains("--hands-free"),
        "{e}"
    );
    assert_eq!(*starts.borrow(), 0);
}

#[test]
fn the_reply_is_not_sent_back_and_talking_over_it_cuts_it() {
    let mut r = rig(true, false);
    let speaker = FakeSpeaker::default();
    let (level, flushes) = (speaker.level.clone(), speaker.flushes.clone());
    // The speaker's echo first (quiet), then the user, much louder.
    let m = mic([vec![tone(20, 600); 50], vec![tone(20, 16000); 30]].concat());
    let io = r.io(m);
    let seen = Rc::new(RefCell::new((0usize, 0usize)));
    let s = seen.clone();
    let go = r.script(90, move |n, b| {
        match n {
            1 => {
                b.say(ev::LIVE_STATE, on());
                *level.borrow_mut() = Some(-20.0);
            }
            48 => {
                assert_eq!(*flushes.borrow(), 0, "its own echo is no interruption");
                s.borrow_mut().0 = b.audio.iter().filter(|x| **x != 0).count();
            }
            _ => {}
        };
        s.borrow_mut().1 = b.audio.iter().filter(|x| x.abs() > 10_000).count();
    });
    run_live(&mut r.c, io, Some(Box::new(speaker.clone())), &live_cfg(), go, |_| {}).unwrap();
    let (echo, user) = *seen.borrow();
    assert_eq!(echo, 0, "silence went out while the reply played");
    assert!(user > 24 * 200, "the user is heard: {user}");
    assert!(*speaker.flushes.borrow() >= 1);
}

#[test]
fn live_connects_again_but_not_for_ever() {
    let mut r = rig(true, false);
    let io = r.io(mic(vec![]));
    let mut dropped = false;
    let go = r.script(2000, move |n, b| {
        if n == 1 {
            b.say(ev::LIVE_STATE, on());
        }
        if n == 5 && !dropped {
            dropped = true;
            b.say(ev::LIVE_STATE, json!({"on": false, "error": "live session closed"}));
        }
        if b.count(ev::LIVE_START) == 2 && b.count("answered") == 0 {
            b.got.push("answered".into());
            // Without an error it was meant: no third try.
            b.say(ev::LIVE_STATE, on());
            b.say(ev::LIVE_STATE, json!({"on": false}));
        }
    });
    let mut lines = vec![];
    let e = run_live(&mut r.c, io, None, &live_cfg(), go, |l| lines.push(l)).unwrap_err();
    assert!(e.contains("the brain ended it"), "{e}");
    assert!(lines.iter().any(|l| l.contains("lost its connection")));
    assert!(lines.iter().any(|l| l == "LIVE is on again"));
    assert!(r.shown.borrow().iter().any(|s| s.live.as_ref().unwrap().reconnecting));
    let mut b = r.brain.borrow_mut();
    b.read();
    assert_eq!(b.count(ev::LIVE_START), 2);
}

#[test]
fn esc_twice_ends_live_and_quiet_ends_it_too() {
    for esc in [true, false] {
        let mut r = rig(true, false);
        let keys = r.keys.clone();
        let m = mic(vec![tone(20, 20); 200]);
        let open = m.open.clone();
        let io = r.io(m);
        let go = r.script(500, move |n, b| match n {
            1 => b.say(ev::LIVE_STATE, on()),
            10 if esc => *keys.borrow_mut() = esc_twice(),
            _ => {}
        });
        let cfg = LiveConfig {
            idle: Duration::from_millis(400),
            ..live_cfg()
        };
        let mut lines = vec![];
        run_live(&mut r.c, io, None, &cfg, go, |l| lines.push(l)).unwrap();
        let want = if esc { "stopped by you" } else { "nothing happened" };
        assert!(lines.last().unwrap().contains(want), "{lines:?}");
        assert!(!*open.borrow());
        let mut b = r.brain.borrow_mut();
        b.read();
        assert_eq!(b.count(ev::LIVE_STOP), 1);
    }
}
