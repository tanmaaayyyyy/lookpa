//! Hands-free listening, OS-neutral: the microphone stays open, [`Vad`] finds
//! where each utterance starts and ends, and every utterance takes the same
//! path as push to talk (`input.audio` frames, then `input.audio.end`), so any
//! planner works and the brain's on-device speech-to-text does the rest.
//!
//! Only with a brain whose speech-to-text runs on this computer: an open
//! microphone is never streamed to a cloud service here (Live, [`crate::live`],
//! is that, with its own consent). Nothing is written to disk.
//!
//! Speech while a task runs still goes to the brain: "stop" stops it, anything
//! else is answered with "still working". Questions are answered with a key
//! ([`crate::safety::Asker`]); no spoken word approves anything.

use std::time::{Duration, Instant};

use crate::protocol::BrainEvent;
use crate::session::Client;
use crate::transport::Transport;
use crate::vad::{Heard, Vad};
use crate::voice::{self, FRAME_EVERY, Microphone, PcmChunker, TICK, describe, send_chunks};

/// The microphone turns itself off after this long without a word or a task.
pub const IDLE_MUTE: Duration = Duration::from_secs(10 * 60);
/// How often a lost microphone is tried again.
const MIC_RETRY: Duration = Duration::from_secs(2);
/// Level changes repaint the badge at most this often.
const LEVEL_EVERY: Duration = Duration::from_millis(100);
/// An utterance that ended while the last one was still being transcribed is
/// sent again, this often and this many times.
const RESEND_AFTER: Duration = Duration::from_millis(300);
const RESENDS: u32 = 10;

/// What an OS binary gives the open-microphone loops.
pub struct OpenMicIo {
    pub mic: Box<dyn Microphone>,
    /// Presses of the mute hotkey since the last call.
    pub mute_presses: Box<dyn FnMut() -> u32>,
    /// The hotkey in words ("Ctrl+Shift+F9").
    pub mute_key: String,
    /// The badge; called on every change, never while a question is open.
    pub show: Box<dyn FnMut(&OpenMicState)>,
    /// What the brain understood (the task title).
    pub heard: Box<dyn FnMut(&str)>,
}

/// The microphone as the badge shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicState {
    /// Open; `level` is the loudest recent sound, 0 to 10.
    Open {
        level: u8,
    },
    /// Open, and this is taken as speech.
    Hearing {
        level: u8,
    },
    Muted,
    /// The device went away; it is tried again.
    Lost,
}

/// What the agent is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    Nothing,
    Transcribing,
    Working,
}

/// A Live run's part of the badge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveBadge {
    /// The company that gets the voice and the screen.
    pub company: String,
    pub seconds: u64,
    pub max_seconds: u64,
    /// The connection dropped and is being made again.
    pub reconnecting: bool,
}

/// Everything the badge says in the open-microphone modes. It is never empty:
/// an open microphone or a Live session always shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenMicState {
    pub mic: MicState,
    pub doing: Doing,
    pub live: Option<LiveBadge>,
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl OpenMicState {
    pub fn mic_open(&self) -> bool {
        matches!(self.mic, MicState::Open { .. } | MicState::Hearing { .. })
    }

    pub fn label(&self, mute_key: &str) -> String {
        let bar = |level: u8| {
            let n = usize::from(level.min(10));
            format!("{}{}", "|".repeat(n), ".".repeat(10 - n))
        };
        let mic = match self.mic {
            MicState::Open { level } | MicState::Hearing { level } => format!("MIC ON {}", bar(level)),
            MicState::Muted => "MIC OFF".into(),
            MicState::Lost => "MICROPHONE LOST, trying again".into(),
        };
        let doing = match (self.doing, self.mic) {
            (Doing::Working, _) if self.mic_open() => "working: say \"stop\" to stop",
            (Doing::Working, _) => "working",
            (Doing::Transcribing, _) => "turning speech into text",
            (Doing::Nothing, MicState::Hearing { .. }) => "listening to you",
            (Doing::Nothing, MicState::Open { .. }) => "just speak",
            (Doing::Nothing, _) => "",
        };
        let keys = match self.mic {
            MicState::Lost => String::new(),
            MicState::Muted => format!("{mute_key} = on"),
            _ => format!("{mute_key} = off"),
        };
        let live = self.live.as_ref().map(|l| {
            let times = format!("LIVE {} of {}", clock(l.seconds), clock(l.max_seconds));
            if l.reconnecting {
                format!("{times}, reconnecting")
            } else {
                format!("{times} to {}", l.company)
            }
        });
        [live.unwrap_or_default(), mic, doing.into(), keys]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("   ")
    }
}

/// Shows a state when it changed; level changes alone at a gentle pace.
pub(crate) struct Shower {
    last: Option<OpenMicState>,
    at: Instant,
}

impl Shower {
    pub(crate) fn new() -> Self {
        Shower {
            last: None,
            at: Instant::now(),
        }
    }

    /// The question took the badge over: show the state again afterwards.
    pub(crate) fn covered(&mut self) {
        self.last = None;
    }

    pub(crate) fn show(&mut self, show: &mut dyn FnMut(&OpenMicState), state: OpenMicState) {
        let same_kind = self.last.as_ref().is_some_and(|l| {
            std::mem::discriminant(&l.mic) == std::mem::discriminant(&state.mic)
                && l.doing == state.doing
                && l.live == state.live
        });
        if self.last.as_ref() == Some(&state) || (same_kind && self.at.elapsed() < LEVEL_EVERY) {
            return;
        }
        show(&state);
        self.at = Instant::now();
        self.last = Some(state);
    }
}

/// The microphone of an open-microphone run: muted, open, or lost and retried.
pub(crate) struct OpenMic {
    pub(crate) muted: bool,
    open: bool,
    retry: Instant,
    pub(crate) level: u8,
}

impl OpenMic {
    /// Open it now; an error here ends the run before it starts.
    pub(crate) fn start(mic: &mut dyn Microphone) -> Result<Self, String> {
        mic.start().map_err(|e| format!("microphone: {e}"))?;
        Ok(OpenMic {
            muted: false,
            open: true,
            retry: Instant::now(),
            level: 0,
        })
    }

    /// Close or open the device itself, so Windows' own microphone sign goes too.
    pub(crate) fn set_muted(&mut self, mic: &mut dyn Microphone, muted: bool) {
        self.muted = muted;
        self.level = 0;
        if muted && self.open {
            mic.stop();
            self.open = false;
        } else if !muted {
            self.open = mic.start().is_ok();
            self.retry = Instant::now() + MIC_RETRY;
        }
    }

    /// What was recorded since the last call; reopens a lost device.
    pub(crate) fn take(&mut self, mic: &mut dyn Microphone, output: &mut impl FnMut(String)) -> Vec<i16> {
        if self.muted {
            return Vec::new();
        }
        if self.open && !mic.alive() {
            mic.stop();
            self.open = false;
            self.retry = Instant::now() + MIC_RETRY;
            output("microphone: the device went away; trying again".into());
        }
        if !self.open && Instant::now() >= self.retry {
            self.open = mic.start().is_ok();
            self.retry = Instant::now() + MIC_RETRY;
            if self.open {
                output("microphone: back".into());
            }
        }
        if !self.open {
            return Vec::new();
        }
        let batch = mic.take();
        if !batch.is_empty() {
            self.level = voice::level(&batch);
        }
        batch
    }

    pub(crate) fn state(&self, hearing: bool) -> MicState {
        match (self.muted, self.open, hearing) {
            (true, ..) => MicState::Muted,
            (_, false, _) => MicState::Lost,
            (.., true) => MicState::Hearing { level: self.level },
            (.., false) => MicState::Open { level: self.level },
        }
    }
}

/// The last utterance, kept in memory until the brain has taken it.
#[derive(Default)]
struct LastUtterance {
    chunks: Vec<Vec<u8>>,
    resend_at: Option<Instant>,
    tries: u32,
}

struct HandsFree {
    vad: Vad,
    chunker: PcmChunker,
    current: Vec<Vec<u8>>,
    last: LastUtterance,
    doing: Doing,
    active: Instant,
}

impl HandsFree {
    /// Send what the microphone gave; an ended utterance becomes a request.
    fn hear<T: Transport>(&mut self, c: &mut Client<T>, batch: &[i16]) -> Result<(), String> {
        for heard in self.vad.push(batch) {
            match heard {
                Heard::Start(samples) => {
                    self.last = LastUtterance::default();
                    // The planner should see the screen as it is when the user speaks.
                    c.capture_once()?;
                    self.send(c, &samples)?;
                }
                Heard::More(samples) => self.send(c, &samples)?,
                Heard::End => self.end(c)?,
            }
            self.active = Instant::now();
        }
        Ok(())
    }

    fn send<T: Transport>(&mut self, c: &mut Client<T>, samples: &[i16]) -> Result<(), String> {
        let chunks = self.chunker.push(samples);
        self.current.extend(chunks.iter().cloned());
        send_chunks(c, chunks)
    }

    fn end<T: Transport>(&mut self, c: &mut Client<T>) -> Result<(), String> {
        if let Some(tail) = self.chunker.flush() {
            c.send_audio(&tail)?;
            self.current.push(tail);
        }
        c.capture_once()?;
        c.end_audio(None)?;
        self.last = LastUtterance {
            chunks: std::mem::take(&mut self.current),
            ..Default::default()
        };
        if self.doing == Doing::Nothing {
            self.doing = Doing::Transcribing;
        }
        Ok(())
    }

    /// The utterance ended while the one before was still being transcribed,
    /// and the brain dropped it. It may be the "stop", so it goes again.
    fn resend<T: Transport>(&mut self, c: &mut Client<T>) -> Result<(), String> {
        let due = self.last.resend_at.is_some_and(|t| Instant::now() >= t);
        if !due || self.vad.speaking() {
            return Ok(());
        }
        self.last.resend_at = None;
        self.last.tries += 1;
        send_chunks(c, self.last.chunks.clone())?;
        c.end_audio(None)
    }

    /// Muted while speaking: what was said so far is forgotten. With a task
    /// running it is sent instead, because forgetting would stop the task.
    fn muted<T: Transport>(&mut self, c: &mut Client<T>) -> Result<(), String> {
        let speaking = self.vad.speaking();
        self.vad = Vad::default();
        if !speaking {
            return Ok(());
        }
        if self.doing == Doing::Working {
            return self.end(c);
        }
        self.chunker = PcmChunker::default();
        self.current.clear();
        c.cancel_audio()
    }

    fn on_event(&mut self, event: &BrainEvent, output: &mut impl FnMut(String)) {
        if let BrainEvent::Error(e) = event {
            if e.code == "audio_busy" && self.last.tries < RESENDS && !self.last.chunks.is_empty() {
                self.last.resend_at = Some(Instant::now() + RESEND_AFTER);
                return;
            }
            if self.doing == Doing::Transcribing {
                self.doing = Doing::Nothing;
            }
            if e.code == "audio" && e.message == "No speech heard" {
                return; // a cough or a door: not worth a line
            }
        }
        let working = describe(event, self.doing == Doing::Working, output);
        self.doing = match (working, event) {
            (true, _) => Doing::Working,
            (false, BrainEvent::TaskUpdated(_) | BrainEvent::Label(_)) => Doing::Nothing,
            (false, _) if self.doing == Doing::Working => Doing::Nothing,
            _ => self.doing,
        };
    }
}

/// Run hands-free listening until Esc twice, the Stop button (or `keep_going`
/// says stop). `capture_once` must have run (the brain plans on the latest frame).
pub fn run_hands_free<T: Transport>(
    c: &mut Client<T>,
    mut io: OpenMicIo,
    idle_mute: Duration,
    mut keep_going: impl FnMut() -> bool,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    if !c.voice_local {
        return Err(
            "hands-free listening needs a brain that turns speech into text on this PC, or everything said \
             near it would go to a cloud service: start it with `freefall serve --stt parakeet:v3`"
                .into(),
        );
    }
    let mut mic = OpenMic::start(io.mic.as_mut())?;
    output(format!(
        "voice: hands-free, just speak. {} turns the microphone off and on. Esc twice ends.",
        io.mute_key
    ));
    let outcome = hands_free_loop(c, &mut io, &mut mic, idle_mute, &mut keep_going, &mut output);
    io.mic.stop(); // never leave it open
    outcome
}

fn hands_free_loop<T: Transport>(
    c: &mut Client<T>,
    io: &mut OpenMicIo,
    mic: &mut OpenMic,
    idle_mute: Duration,
    keep_going: &mut impl FnMut() -> bool,
    output: &mut impl FnMut(String),
) -> Result<(), String> {
    let mut h = HandsFree {
        vad: Vad::default(),
        chunker: PcmChunker::default(),
        current: Vec::new(),
        last: LastUtterance::default(),
        doing: Doing::Nothing,
        active: Instant::now(),
    };
    let mut shower = Shower::new();
    let mut shown_results = c.results.len();
    let mut last_frame = Instant::now();
    while keep_going() {
        c.poll_user()?;
        if c.stopped() {
            break;
        }
        let idle = !mic.muted && h.active.elapsed() >= idle_mute;
        if (io.mute_presses)() % 2 == 1 || idle {
            mic.set_muted(io.mic.as_mut(), !mic.muted);
            h.active = Instant::now();
            if mic.muted {
                h.muted(c)?;
            }
            output(match (mic.muted, idle) {
                (true, true) => format!("microphone off: nothing was said for a while. {} = on", io.mute_key),
                (true, false) => "microphone off".into(),
                (false, _) => "microphone on".into(),
            });
        }
        let batch = mic.take(io.mic.as_mut(), output);
        h.hear(c, &batch)?;
        h.resend(c)?;
        if let Some(event) = c.pump(TICK)? {
            if let BrainEvent::TaskUpdated(t) = &event
                && t.state == "active"
            {
                (io.heard)(&t.title);
            }
            h.on_event(&event, output);
        }
        if h.doing == Doing::Working || c.question_open() {
            h.active = Instant::now();
        }
        shown_results = show_results(c, shown_results, output);
        if h.doing == Doing::Working && last_frame.elapsed() >= FRAME_EVERY {
            c.capture_once()?;
            last_frame = Instant::now();
        }
        if c.question_open() {
            shower.covered();
        } else {
            let state = OpenMicState {
                mic: mic.state(h.vad.speaking()),
                doing: h.doing,
                live: None,
            };
            shower.show(io.show.as_mut(), state);
        }
    }
    Ok(())
}

/// Print the command results from `from` on; returns how many there are now.
pub(crate) fn show_results<T: Transport>(c: &Client<T>, from: usize, output: &mut impl FnMut(String)) -> usize {
    for r in &c.results[from..] {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    c.results.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_always_says_whether_the_microphone_is_on() {
        let state = |mic, doing| OpenMicState { mic, doing, live: None };
        let open = state(MicState::Open { level: 3 }, Doing::Nothing).label("F9");
        assert!(open.contains("MIC ON |||.......") && open.contains("just speak") && open.contains("F9 = off"));
        let busy = state(MicState::Open { level: 0 }, Doing::Working).label("F9");
        assert!(busy.contains("MIC ON") && busy.contains("say \"stop\""));
        for doing in [Doing::Nothing, Doing::Working, Doing::Transcribing] {
            let off = state(MicState::Muted, doing).label("F9");
            assert!(
                off.contains("MIC OFF") && off.contains("F9 = on") && !off.contains("say"),
                "{off}"
            );
            assert!(state(MicState::Lost, doing).label("F9").contains("MICROPHONE LOST"));
        }
    }

    #[test]
    fn a_live_badge_names_the_company_and_the_time() {
        let mut live = LiveBadge {
            company: "Google".into(),
            seconds: 187,
            max_seconds: 900,
            reconnecting: false,
        };
        let label = |live: &LiveBadge, mic| {
            OpenMicState {
                mic,
                doing: Doing::Nothing,
                live: Some(live.clone()),
            }
            .label("F9")
        };
        assert!(label(&live, MicState::Open { level: 0 }).starts_with("LIVE 3:07 of 15:00 to Google   MIC ON"));
        assert!(
            label(&live, MicState::Muted).starts_with("LIVE 3:07"),
            "muted is still Live"
        );
        live.reconnecting = true;
        assert!(label(&live, MicState::Muted).contains("reconnecting"));
    }
}
