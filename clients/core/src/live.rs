//! Live mode, OS-neutral: one always-on session with a realtime model. The
//! microphone goes to the brain without a break, about one screen frame a
//! second goes with it, and the model's voice comes back (media kind 3). Same
//! wire as the macOS app: `live.start`, `live.state`, `live.transcript`,
//! `live.activity`, `live.stop`; commands and questions as everywhere.
//!
//! It is paid and private data leaves the computer, so: nothing is recorded
//! before the brain says the session is on, the badge shows it all the time,
//! and it ends by itself after a quiet time and at a maximum length.

use std::time::{Duration, Instant};

use crate::openmic::{Doing, LiveBadge, OpenMic, OpenMicIo, OpenMicState, Shower, show_results};
use crate::protocol::BrainEvent;
use crate::protocol::brain::{LiveState, Speaker as Who};
use crate::session::Client;
use crate::transport::Transport;
use crate::vad::EchoGate;
use crate::voice::{FRAME_EVERY, PcmChunker, SAMPLE_RATE, TICK, describe, send_chunks};

/// The brain's and the macOS app's default.
pub const DEFAULT_PROVIDER: &str = "gemini-live:gemini-live-1";
pub const DEFAULT_IDLE_S: u64 = 120;
pub const DEFAULT_MAX_S: u64 = 15 * 60;
/// No flag goes past an hour: a forgotten session has an end.
pub const LONGEST_S: u64 = 60 * 60;

const START_LIMIT: Duration = Duration::from_secs(25);
/// Waits before each new try after the connection dropped.
const RETRY: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];
/// A session that lasted this long gets all its tries back.
const STEADY: Duration = Duration::from_secs(60);
/// After an interruption, leftovers of the old reply are dropped this long at most.
const DROP_REPLY: Duration = Duration::from_secs(3);
/// While muted, frames go on only this long after the last activity.
const MUTED_FRAMES: Duration = Duration::from_secs(5);

/// Plays the model's voice.
pub trait Speaker {
    /// Queue 24 kHz mono samples.
    fn play(&mut self, samples: &[i16]);
    /// Stop at once and forget the rest.
    fn flush(&mut self);
    /// How loud it is right now (dB below full scale); None when silent.
    fn level(&mut self) -> Option<f32>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConfig {
    /// `gemini-live:<model>`, `openai-realtime:<model>` or `fake:fixture`.
    pub provider: String,
    /// Play the model's voice.
    pub speak: bool,
    /// Ends after this long without speech or an action.
    pub idle: Duration,
    pub max: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        LiveConfig {
            provider: DEFAULT_PROVIDER.into(),
            speak: true,
            idle: Duration::from_secs(DEFAULT_IDLE_S),
            max: Duration::from_secs(DEFAULT_MAX_S),
        }
    }
}

/// Who gets the voice and the screen, and the environment variable their key
/// is read from. None: not a Live provider this client starts (as in the
/// macOS app, the untested ones are left out).
pub fn company(provider: &str) -> Option<(&'static str, &'static str)> {
    match provider.split(':').next().unwrap_or_default() {
        "gemini-live" | "gemini" => Some(("Google", "GEMINI_API_KEY")),
        "openai-realtime" | "realtime" | "openai" => Some(("OpenAI", "OPENAI_API_KEY")),
        "fake" => Some(("a test script", "")),
        _ => None,
    }
}

/// The brain's reason in words the user can act on.
pub fn explain(error: &str, provider: &str) -> String {
    let (who, key) = company(provider).unwrap_or(("the provider", "its API key"));
    let lower = error.to_ascii_lowercase();
    if lower.contains("api key") && lower.contains("no ") {
        return format!(
            "Live did not start: it needs a paid {who} API key, and {key} is not set. \
             Hands-free listening (--hands-free) needs no key."
        );
    }
    if lower.contains("voice stays on this mac") || lower.contains("would stream your voice to its model") {
        return "Live did not start: this brain keeps your voice on this PC (its --stt is an on-device model), and \
                Live streams it. Start the brain for Live with another --stt, or use --hands-free."
            .into();
    }
    format!("Live did not start: {error}")
}

/// Why a Live session ended by itself.
fn over(cfg: &LiveConfig, began: Instant, active: Instant) -> Option<String> {
    if began.elapsed() >= cfg.max {
        return Some(format!("the {} limit", minutes(cfg.max)));
    }
    (active.elapsed() >= cfg.idle).then(|| format!("nothing happened for {}", minutes(cfg.idle)))
}

fn minutes(d: Duration) -> String {
    match d.as_secs() {
        s if s >= 60 && s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

enum Link {
    On {
        since: Instant,
    },
    /// `live.start` was sent; waiting for `live.state`.
    Starting {
        since: Instant,
    },
    /// Waiting to try again.
    Down {
        until: Instant,
    },
}

struct Live<'a> {
    cfg: &'a LiveConfig,
    speaker: Option<Box<dyn Speaker>>,
    gate: EchoGate,
    chunker: PcmChunker,
    link: Link,
    tries: usize,
    /// Set while leftovers of an interrupted reply are dropped.
    dropping: Option<Instant>,
    working: bool,
    active: Instant,
}

/// Run Live until Esc twice, the Stop button, the idle time, the maximum
/// length (or `keep_going` says stop). The session must have been created
/// with `ClientConfig::live`, and `capture_once` must have run.
pub fn run_live<T: Transport>(
    c: &mut Client<T>,
    mut io: OpenMicIo,
    speaker: Option<Box<dyn Speaker>>,
    cfg: &LiveConfig,
    mut keep_going: impl FnMut() -> bool,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    let (who, _) = company(&cfg.provider).ok_or_else(|| format!("unknown Live provider {:?}", cfg.provider))?;
    first_start(c, cfg, &mut keep_going, &mut output)?;
    if c.stopped() {
        return Ok(());
    }
    let began = Instant::now();
    let result = OpenMic::start(io.mic.as_mut()).and_then(|mut mic| {
        output(format!(
            "voice: LIVE is on: your voice and screen go to {who} until it ends (at most {}, or {} without activity). \
             {} turns the microphone off and on. Esc twice ends.",
            minutes(cfg.max),
            minutes(cfg.idle),
            io.mute_key
        ));
        let mut live = Live {
            cfg,
            speaker,
            gate: EchoGate::default(),
            chunker: PcmChunker::default(),
            link: Link::On { since: began },
            tries: 0,
            dropping: None,
            working: false,
            active: began,
        };
        let r = live.run(c, &mut io, &mut mic, (who, began), &mut keep_going, &mut output);
        live.flush();
        r
    });
    io.mic.stop();
    let stopped = c.live_stop();
    let s = began.elapsed().as_secs();
    let why = match &result {
        Ok(why) => why.clone(),
        Err(_) => "an error".into(),
    };
    output(format!("LIVE ended after {}:{:02}: {why}", s / 60, s % 60));
    result.and(stopped)
}

/// Send `live.start` and wait for the answer. Nothing is recorded yet.
fn first_start<T: Transport>(
    c: &mut Client<T>,
    cfg: &LiveConfig,
    keep_going: &mut impl FnMut() -> bool,
    output: &mut impl FnMut(String),
) -> Result<(), String> {
    c.live_start(&cfg.provider, cfg.speak)?;
    let deadline = Instant::now() + START_LIMIT;
    while Instant::now() < deadline && keep_going() {
        c.poll_user()?;
        if c.stopped() {
            return Ok(());
        }
        match c.pump(TICK)? {
            Some(BrainEvent::LiveState(LiveState { on: true, .. })) => return Ok(()),
            Some(BrainEvent::LiveState(l)) => {
                return Err(explain(l.error.as_deref().unwrap_or("no reason given"), &cfg.provider));
            }
            Some(event) => {
                describe(&event, false, output);
            }
            None => {}
        }
    }
    let _ = c.live_stop();
    Err("Live did not start: no answer from the brain".into())
}

impl Live<'_> {
    /// Ok(why) when it ended as planned.
    fn run<T: Transport>(
        &mut self,
        c: &mut Client<T>,
        io: &mut OpenMicIo,
        mic: &mut OpenMic,
        (who, began): (&str, Instant),
        keep_going: &mut impl FnMut() -> bool,
        output: &mut impl FnMut(String),
    ) -> Result<String, String> {
        let mut shower = Shower::new();
        let mut shown_results = c.results.len();
        let mut last_frame = Instant::now();
        while keep_going() {
            c.poll_user()?;
            if c.stopped() {
                return Ok("stopped by you".into());
            }
            if c.question_open() {
                self.active = Instant::now();
            }
            if let Some(why) = over(self.cfg, began, self.active) {
                return Ok(why);
            }
            if (io.mute_presses)() % 2 == 1 {
                mic.set_muted(io.mic.as_mut(), !mic.muted);
                output(format!("microphone {}", if mic.muted { "off" } else { "on" }));
                if mic.muted {
                    self.pause_audio(c)?;
                }
            }
            let batch = mic.take(io.mic.as_mut(), output);
            self.send_mic(c, &batch)?;
            self.keep_link(c)?;
            if let Some(event) = c.pump(TICK)? {
                if let BrainEvent::TaskUpdated(t) = &event
                    && t.state == "active"
                {
                    (io.heard)(&t.title);
                }
                self.on_event(&event, output)?;
            }
            self.play(c.take_voice());
            shown_results = show_results(c, shown_results, output);
            // Muted and quiet: the picture is not worth its price.
            let look = !mic.muted || self.working || self.active.elapsed() < MUTED_FRAMES;
            if look && self.is_on() && last_frame.elapsed() >= FRAME_EVERY {
                c.capture_once()?;
                last_frame = Instant::now();
            }
            if c.question_open() {
                shower.covered();
                continue;
            }
            let state = OpenMicState {
                mic: mic.state(false),
                doing: if self.working { Doing::Working } else { Doing::Nothing },
                live: Some(LiveBadge {
                    company: who.to_string(),
                    seconds: began.elapsed().as_secs(),
                    max_seconds: self.cfg.max.as_secs(),
                    reconnecting: !self.is_on(),
                }),
            };
            shower.show(io.show.as_mut(), state);
        }
        Ok("stopped".into())
    }

    fn is_on(&self) -> bool {
        matches!(self.link, Link::On { .. })
    }

    fn flush(&mut self) {
        if let Some(s) = self.speaker.as_mut() {
            s.flush();
        }
    }

    /// The microphone, with silence where only the reply was heard.
    fn send_mic<T: Transport>(&mut self, c: &mut Client<T>, batch: &[i16]) -> Result<(), String> {
        let level = self.speaker.as_mut().and_then(|s| s.level());
        let gated = self.gate.push(batch, level);
        if gated.barge_in {
            self.flush();
            self.dropping = Some(Instant::now());
        }
        if !self.is_on() {
            self.chunker = PcmChunker::default(); // nobody listens: nothing is kept
            return Ok(());
        }
        send_chunks(c, self.chunker.push(&gated.samples))
    }

    /// Muted: a second of silence tells the model the sentence is over.
    fn pause_audio<T: Transport>(&mut self, c: &mut Client<T>) -> Result<(), String> {
        self.gate = EchoGate::default();
        if !self.is_on() {
            return Ok(());
        }
        send_chunks(c, self.chunker.push(&vec![0; SAMPLE_RATE as usize]))
    }

    fn play(&mut self, voice: Vec<i16>) {
        if self.dropping.is_some_and(|t| t.elapsed() >= DROP_REPLY) {
            self.dropping = None;
        }
        if voice.is_empty() || self.dropping.is_some() {
            return;
        }
        if let Some(s) = self.speaker.as_mut() {
            s.play(&voice);
        }
    }

    fn on_event(&mut self, event: &BrainEvent, output: &mut impl FnMut(String)) -> Result<(), String> {
        match event {
            BrainEvent::LiveState(l) => return self.on_state(l, output),
            BrainEvent::LiveTranscript(t) => {
                if !t.text.trim().is_empty() {
                    self.active = Instant::now();
                }
                if t.is_final == Some(true) {
                    let who = if t.role == Who::User { "you" } else { "reply" };
                    output(format!("{who}: {}", t.text));
                    if t.role == Who::Agent {
                        self.dropping = None; // that reply is complete
                    }
                }
            }
            BrainEvent::LiveActivity(a) => {
                if a.who == Who::Agent && a.interrupted == Some(true) {
                    self.flush();
                    self.dropping = None; // what comes now is the next reply
                } else if a.who == Who::User && a.active {
                    self.active = Instant::now();
                }
            }
            BrainEvent::Commands(_) | BrainEvent::ConfirmRequest(_) | BrainEvent::TaskUpdated(_) => {
                self.active = Instant::now();
            }
            _ => {}
        }
        self.working = describe(event, self.working, output) || matches!(event, BrainEvent::Commands(_));
        if self.working {
            self.active = Instant::now();
        }
        Ok(())
    }

    fn on_state(&mut self, l: &LiveState, output: &mut impl FnMut(String)) -> Result<(), String> {
        if l.on {
            output("LIVE is on again".into());
            self.link = Link::On { since: Instant::now() };
            return Ok(());
        }
        if let Link::On { since } = self.link
            && since.elapsed() >= STEADY
        {
            self.tries = 0;
        }
        self.flush();
        self.working = false;
        let why = l.error.as_deref().unwrap_or("the brain ended it");
        // Without an error the brain meant it (a stop, the private-window guard).
        let Some(wait) = RETRY.get(self.tries).filter(|_| l.error.is_some()) else {
            return Err(format!("Live ended: {why}"));
        };
        self.tries += 1;
        output(format!(
            "LIVE lost its connection ({why}); trying again in {} s",
            wait.as_secs()
        ));
        self.link = Link::Down {
            until: Instant::now() + *wait,
        };
        Ok(())
    }

    fn keep_link<T: Transport>(&mut self, c: &mut Client<T>) -> Result<(), String> {
        match self.link {
            Link::Down { until } if Instant::now() >= until => {
                self.link = Link::Starting { since: Instant::now() };
                c.live_start(&self.cfg.provider, self.cfg.speak)
            }
            Link::Starting { since } if since.elapsed() >= START_LIMIT => {
                Err("Live ended: the brain did not answer".into())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_companies_get_the_voice_and_the_screen() {
        assert_eq!(company(DEFAULT_PROVIDER), Some(("Google", "GEMINI_API_KEY")));
        assert_eq!(company("openai-realtime:gpt-realtime-2.1").unwrap().0, "OpenAI");
        assert_eq!(company("fake:fixture").unwrap().0, "a test script");
        assert_eq!(company("qwen:x"), None);
        assert_eq!(company(""), None);
    }

    #[test]
    fn a_missing_key_is_explained_with_the_way_out() {
        let why = explain(
            "ProviderError: no Gemini API key (set GEMINI_API_KEY)",
            DEFAULT_PROVIDER,
        );
        for want in ["Google", "GEMINI_API_KEY is not set", "--hands-free"] {
            assert!(why.contains(want), "{why}");
        }
        assert!(explain("ProviderError: no openai API key", "openai-realtime").contains("OPENAI_API_KEY"));
        let local = explain("Voice stays on this Mac is on: Live mode would", DEFAULT_PROVIDER);
        assert!(local.contains("--stt"), "{local}");
        assert!(explain("TimeoutError: x", DEFAULT_PROVIDER).contains("TimeoutError: x"));
    }

    #[test]
    fn the_default_run_ends_by_itself() {
        let d = LiveConfig::default();
        assert!(d.idle <= Duration::from_secs(180) && d.max <= Duration::from_secs(1800));
        let now = Instant::now();
        assert_eq!(over(&d, now, now), None);
        let short = LiveConfig {
            max: Duration::ZERO,
            ..d.clone()
        };
        assert_eq!(over(&short, now, now).unwrap(), "the 0 s limit");
        let quiet = LiveConfig {
            idle: Duration::ZERO,
            ..d
        };
        assert!(over(&quiet, now, now).unwrap().contains("nothing happened"));
    }
}
