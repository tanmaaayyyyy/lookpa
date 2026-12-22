//! Push to talk, OS-neutral: hold the talk key, speak, release, the agent
//! acts. Same wire as the macOS app: while the key is held the microphone's
//! 24 kHz mono PCM16 goes to the brain in 40 ms media frames (kind 2), and
//! `input.audio.end` on release asks the brain to transcribe it (its `--stt`)
//! and start a task from the text.
//!
//! The microphone is opened when the key goes down and closed when it comes
//! up; nothing is recorded or sent in between utterances. The OS crates add
//! the key source and the microphone behind [`Microphone`].

use std::time::{Duration, Instant};

use crate::protocol::{BrainEvent, WireCommand};
use crate::session::Client;
use crate::transport::Transport;

/// The brain's audio rate (`input.audio` is PCM16 24 kHz mono).
pub const SAMPLE_RATE: u32 = 24_000;
/// Chunk length on the wire, as the macOS client (20-40 ms).
pub const CHUNK_MS: u32 = 40;
pub const SAMPLES_PER_CHUNK: usize = (SAMPLE_RATE * CHUNK_MS / 1000) as usize;
/// Below this peak (about -40 dBFS) the recording is called silent.
const QUIET_PEAK: i16 = 328;
/// Below this (about -27 dBFS) speech is often not understood.
const LOW_PEAK: i16 = 1500;
/// How long one tick waits for the brain; also the key's latency.
pub(crate) const TICK: Duration = Duration::from_millis(20);
/// Fresh frames while a task runs, as the text runner does.
pub(crate) const FRAME_EVERY: Duration = Duration::from_secs(1);

/// Little-endian PCM16, the wire's sample format.
pub fn le_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// Collects samples and hands out fixed 40 ms chunks; `flush` gives the rest.
#[derive(Debug, Default)]
pub struct PcmChunker {
    pending: Vec<i16>,
}

impl PcmChunker {
    pub fn push(&mut self, samples: &[i16]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(samples);
        let full = self.pending.len() / SAMPLES_PER_CHUNK * SAMPLES_PER_CHUNK;
        let ready: Vec<i16> = self.pending.drain(..full).collect();
        ready.chunks(SAMPLES_PER_CHUNK).map(le_bytes).collect()
    }

    pub fn flush(&mut self) -> Option<Vec<u8>> {
        (!self.pending.is_empty()).then(|| le_bytes(&std::mem::take(&mut self.pending)))
    }
}

/// A press or a release of the talk key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TalkEdge {
    Down,
    Up,
}

/// Raw key-downs and key-ups of the talk key to edges: auto-repeat while it
/// is held is one press, a stray key-up is nothing.
#[derive(Debug, Default)]
pub struct TalkKey {
    held: bool,
}

impl TalkKey {
    pub fn on_key(&mut self, down: bool) -> Option<TalkEdge> {
        match (self.held, down) {
            (false, true) => {
                self.held = true;
                Some(TalkEdge::Down)
            }
            (true, false) => {
                self.held = false;
                Some(TalkEdge::Up)
            }
            _ => None,
        }
    }
}

/// A microphone that records only between `start` and `stop`.
pub trait Microphone {
    /// Open the default input. An error leaves it closed.
    fn start(&mut self) -> Result<(), String>;
    /// Samples (24 kHz mono) recorded since the last call.
    fn take(&mut self) -> Vec<i16>;
    /// Close it and return what was recorded since the last `take`.
    fn stop(&mut self) -> Vec<i16>;
    /// False when the device went away while open (unplugged, taken over).
    fn alive(&self) -> bool {
        true
    }
}

/// What an OS binary gives the voice loop.
pub struct VoiceIo {
    /// The talk key's edges since the last call (already de-duplicated).
    pub talk: Box<dyn FnMut() -> Vec<TalkEdge>>,
    pub mic: Box<dyn Microphone>,
    /// The key in words, for the console ("Right Ctrl").
    pub key_name: String,
    /// Where the run stands, for an on-screen badge; called on every change.
    pub show: Box<dyn FnMut(VoiceState)>,
    /// What the brain understood (the task title), so the badge can say it
    /// before Freefall acts; called when a task starts.
    pub heard: Box<dyn FnMut(&str)>,
}

/// Where push to talk stands, for an on-screen badge beside the console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceState {
    /// Waiting for the talk key: the badge is hidden.
    Idle,
    /// Recording; `level` is the loudest recent sound, 0 to 10.
    Listening { level: u8 },
    /// Released: the brain is turning the audio into text.
    Transcribing,
    /// A task is running.
    Working,
}

impl VoiceState {
    /// The badge text; None hides the badge.
    pub fn label(self, key_name: &str) -> Option<String> {
        match self {
            VoiceState::Idle => None,
            VoiceState::Listening { level } => {
                let n = usize::from(level.min(10));
                Some(format!(
                    "Listening {}{}  release {key_name} to send",
                    "|".repeat(n),
                    ".".repeat(10 - n)
                ))
            }
            VoiceState::Transcribing => Some("Heard you: turning speech into text...".into()),
            VoiceState::Working => Some("Working on it...".into()),
        }
    }
}

/// A sample's level in dB below full scale (0 is the loudest possible).
fn dbfs(peak: i16) -> f64 {
    20.0 * (f64::from(peak.max(1)) / 32767.0).log10()
}

/// A WAV file of 24 kHz mono PCM16 samples.
fn wav(samples: &[i16]) -> Vec<u8> {
    let data = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    out.extend_from_slice(&le_bytes(samples));
    out
}

/// 0 to 10 from a batch's loudest sample (log scale: speech reads 5 to 9,
/// a quiet room 0 to 2).
pub fn level(samples: &[i16]) -> u8 {
    let peak = samples.iter().map(|s| s.saturating_abs()).max().unwrap_or(0);
    if peak <= 1 {
        return 0;
    }
    // 20*log10(peak/32767) runs from about -90 to 0 dB; map -60..0 to 0..10.
    let db = 20.0 * (f64::from(peak) / 32767.0).log10();
    ((db + 60.0) / 6.0).clamp(0.0, 10.0).round() as u8
}

/// One utterance being recorded.
struct Recording {
    chunker: PcmChunker,
    samples: usize,
    peak: i16,
    /// Every sample, kept only when FREEFALL_VOICE_WAV asks for a copy.
    kept: Option<Vec<i16>>,
}

/// Opt-in, for diagnosing what the brain heard: the last utterance is
/// written to this WAV file (24 kHz mono PCM16). Off unless set.
const SAVE_ENV: &str = "FREEFALL_VOICE_WAV";

impl Recording {
    fn new() -> Self {
        Recording {
            chunker: PcmChunker::default(),
            samples: 0,
            peak: 0,
            kept: std::env::var_os(SAVE_ENV).map(|_| Vec::new()),
        }
    }

    /// Write the kept samples where FREEFALL_VOICE_WAV says; a note for the console.
    fn save(&self) -> Option<String> {
        let kept = self.kept.as_ref()?;
        let path = std::env::var_os(SAVE_ENV)?;
        let shown = std::path::Path::new(&path).display().to_string();
        Some(match std::fs::write(&path, wav(kept)) {
            Ok(()) => format!("saved this recording to {shown}"),
            Err(e) => format!("could not save the recording to {shown}: {e}"),
        })
    }

    fn push(&mut self, samples: &[i16]) -> Vec<Vec<u8>> {
        self.samples += samples.len();
        let loudest = samples.iter().map(|s| s.saturating_abs()).max().unwrap_or(0);
        self.peak = self.peak.max(loudest);
        if let Some(kept) = self.kept.as_mut() {
            kept.extend_from_slice(samples);
        }
        self.chunker.push(samples)
    }

    /// What the console says on release.
    fn summary(&self) -> String {
        let seconds = self.samples as f64 / f64::from(SAMPLE_RATE);
        if self.samples == 0 {
            "sent: no audio (the microphone gave nothing); transcribing anyway".into()
        } else if self.peak < QUIET_PEAK {
            format!("sent {seconds:.1} s of near-silence: is the microphone muted? transcribing")
        } else {
            let quiet = if self.peak < LOW_PEAK {
                "; quiet: speak closer or louder"
            } else {
                ""
            };
            format!(
                "sent {seconds:.1} s of audio, transcribing (loudest {:.0} dBFS{quiet})",
                dbfs(self.peak)
            )
        }
    }
}

/// Run push to talk until Esc twice (or `keep_going` says stop): every
/// utterance becomes a task, one after another, without restarting.
/// `capture_once` must have run (the brain plans on the latest frame).
pub fn run_voice<T: Transport>(
    c: &mut Client<T>,
    mut io: VoiceIo,
    mut keep_going: impl FnMut() -> bool,
    mut output: impl FnMut(String),
) -> Result<(), String> {
    output(format!(
        "voice: hold {} and speak, release to send. Esc twice ends.",
        io.key_name
    ));
    let mut recording: Option<Recording> = None;
    let mut shown_results = c.results.len();
    let mut task_running = false;
    let mut last_frame = Instant::now();
    let mut shown = VoiceState::Idle;
    let mut set = move |io: &mut VoiceIo, state: VoiceState| {
        if state != shown {
            shown = state;
            (io.show)(state);
        }
    };
    let outcome = loop {
        if !keep_going() {
            break Ok(());
        }
        if let Err(e) = c.poll_user() {
            break Err(e);
        }
        if c.stopped() {
            break Ok(());
        }
        for edge in (io.talk)() {
            let step = match edge {
                TalkEdge::Down => press(c, &mut io, &mut recording, &mut output),
                TalkEdge::Up => release(c, &mut io, &mut recording, &mut output),
            };
            if let Err(e) = step {
                set(&mut io, VoiceState::Idle);
                return finish(&mut io, recording, Err(e));
            }
            match (edge, recording.is_some()) {
                (TalkEdge::Down, true) => set(&mut io, VoiceState::Listening { level: 0 }),
                (TalkEdge::Up, false) => set(&mut io, VoiceState::Transcribing),
                _ => {}
            }
        }
        if let Some(r) = recording.as_mut() {
            let batch = io.mic.take();
            if !batch.is_empty() {
                set(&mut io, VoiceState::Listening { level: level(&batch) });
            }
            if let Err(e) = send_chunks(c, r.push(&batch)) {
                break Err(e);
            }
        }
        let event = match c.pump(TICK) {
            Ok(event) => event,
            Err(e) => break Err(e),
        };
        if let Some(event) = &event {
            if let BrainEvent::TaskUpdated(t) = event
                && t.state == "active"
            {
                (io.heard)(&t.title);
            }
            task_running = describe(event, task_running, &mut output);
            if recording.is_none()
                && let Some(state) = badge_after(event, task_running)
            {
                set(&mut io, state);
            }
        }
        for r in &c.results[shown_results..] {
            let error = r.error.as_deref().unwrap_or_default();
            output(format!("{} ok={} {error}", r.cmd_id, r.ok));
        }
        shown_results = c.results.len();
        if task_running && last_frame.elapsed() >= FRAME_EVERY {
            if let Err(e) = c.capture_once() {
                break Err(e);
            }
            last_frame = Instant::now();
        }
    };
    set(&mut io, VoiceState::Idle);
    finish(&mut io, recording, outcome)
}

/// The badge after a brain event (None leaves it as it is): working while
/// a task runs, hidden once it ends or the brain reports a problem.
fn badge_after(event: &BrainEvent, running: bool) -> Option<VoiceState> {
    match event {
        BrainEvent::TaskUpdated(_) | BrainEvent::Label(_) => {
            Some(if running { VoiceState::Working } else { VoiceState::Idle })
        }
        BrainEvent::Error(_) if !running => Some(VoiceState::Idle),
        _ => None,
    }
}

/// Never leave the microphone open when the loop ends.
fn finish(io: &mut VoiceIo, recording: Option<Recording>, outcome: Result<(), String>) -> Result<(), String> {
    if recording.is_some() {
        io.mic.stop();
    }
    outcome
}

fn press<T: Transport>(
    c: &mut Client<T>,
    io: &mut VoiceIo,
    recording: &mut Option<Recording>,
    output: &mut impl FnMut(String),
) -> Result<(), String> {
    if recording.is_some() {
        return Ok(());
    }
    match io.mic.start() {
        Ok(()) => {
            *recording = Some(Recording::new());
            // Before the frame below: the user starts talking on the badge.
            (io.show)(VoiceState::Listening { level: 0 });
            output(format!("listening... release {} to send", io.key_name));
        }
        // The run goes on: the user can fix the microphone and try again.
        Err(e) => output(format!("microphone: {e}")),
    }
    // The planner should see the screen as it is when the user speaks.
    c.capture_once().map(|_| ())
}

fn release<T: Transport>(
    c: &mut Client<T>,
    io: &mut VoiceIo,
    recording: &mut Option<Recording>,
    output: &mut impl FnMut(String),
) -> Result<(), String> {
    let Some(mut r) = recording.take() else {
        return Ok(());
    };
    let rest = io.mic.stop();
    send_chunks(c, r.push(&rest))?;
    if let Some(tail) = r.chunker.flush() {
        c.send_audio(&tail)?;
    }
    c.capture_once()?;
    c.end_audio(None)?;
    output(r.summary());
    if let Some(note) = r.save() {
        output(note);
    }
    Ok(())
}

pub(crate) fn send_chunks<T: Transport>(c: &mut Client<T>, chunks: Vec<Vec<u8>>) -> Result<(), String> {
    chunks.iter().try_for_each(|chunk| c.send_audio(chunk))
}

/// One console line per brain event worth showing. Returns whether a task
/// is running after it.
pub(crate) fn describe(event: &BrainEvent, running: bool, output: &mut impl FnMut(String)) -> bool {
    match event {
        BrainEvent::TaskUpdated(t) => {
            output(format!("task {}: {}", t.state, t.title));
            // The brain resends older tasks too ("queued" when a new one starts).
            if t.state == "active" {
                true
            } else {
                running && t.state == "queued"
            }
        }
        BrainEvent::Commands(batch) => {
            for WireCommand { cmd_id, line, .. } in &batch.cmds {
                output(format!("{cmd_id}: {line}"));
            }
            running
        }
        BrainEvent::Say(s) => {
            output(format!("say: {}", s.text));
            running
        }
        BrainEvent::Error(e) => {
            output(format!("brain: {} ({})", e.message, e.code));
            running
        }
        BrainEvent::ConfirmRequest(r) => {
            output(format!("asked: {}", r.summary));
            running
        }
        BrainEvent::Label(l) if matches!(l.label.as_str(), "Paused" | "Listening") => false,
        _ => running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_40_ms_of_little_endian_pcm16_and_flush_keeps_the_rest() {
        let mut ch = PcmChunker::default();
        assert_eq!(SAMPLES_PER_CHUNK, 960);
        assert!(ch.push(&[1; 959]).is_empty(), "less than a chunk waits");
        let out = ch.push(&[-2; 962]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|c| c.len() == 1920));
        assert_eq!(&out[0][..2], &[1, 0]);
        assert_eq!(&out[0][1918..], &(-2i16).to_le_bytes());
        assert_eq!(ch.flush(), Some(le_bytes(&[-2; 1])));
        assert_eq!(ch.flush(), None, "flush empties it");
        assert_eq!(le_bytes(&[0x0102, -1]), vec![0x02, 0x01, 0xff, 0xff]);
    }

    #[test]
    fn quiet_speech_is_called_out_and_normal_speech_is_not() {
        let mut r = Recording::new();
        r.push(&[500; 2400]);
        assert!(r.summary().contains("quiet: speak closer or louder"), "{}", r.summary());
        let mut r = Recording::new();
        r.push(&[8000; 2400]);
        assert!(!r.summary().contains("quiet"), "{}", r.summary());
        let mut r = Recording::new();
        r.push(&[100; 2400]);
        assert!(r.summary().contains("near-silence"));
    }

    #[test]
    fn a_saved_recording_is_a_24_khz_mono_wav() {
        let w = wav(&[1, -2]);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 40);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 24_000);
        assert_eq!(&w[36..40], b"data");
        assert_eq!(&w[44..], &[1, 0, 0xfe, 0xff]);
        assert_eq!(dbfs(32767).round(), 0.0);
        assert_eq!(dbfs(328).round(), -40.0);
    }

    #[test]
    fn the_badge_shows_a_level_meter_and_hides_when_idle() {
        assert_eq!(level(&[]), 0);
        assert_eq!(level(&[0, 1, -1]), 0, "digital silence");
        assert!(level(&[30, -27]) <= 2, "a quiet room");
        assert!((5..=9).contains(&level(&[3_000, -8_000])), "speech");
        assert_eq!(level(&[i16::MIN]), 10, "full scale, no overflow");
        assert_eq!(VoiceState::Idle.label("Right Alt"), None);
        assert_eq!(
            VoiceState::Listening { level: 3 }.label("Right Alt").unwrap(),
            "Listening |||.......  release Right Alt to send"
        );
        assert!(
            VoiceState::Listening { level: 99 }
                .label("x")
                .unwrap()
                .contains("||||||||||")
        );
        assert!(VoiceState::Transcribing.label("x").is_some());
        assert!(VoiceState::Working.label("x").is_some());
    }

    #[test]
    fn auto_repeat_is_one_press_and_a_stray_release_is_nothing() {
        let mut k = TalkKey::default();
        assert_eq!(k.on_key(false), None);
        assert_eq!(k.on_key(true), Some(TalkEdge::Down));
        assert_eq!(k.on_key(true), None, "auto-repeat");
        assert_eq!(k.on_key(true), None);
        assert_eq!(k.on_key(false), Some(TalkEdge::Up));
        assert_eq!(k.on_key(false), None);
        assert_eq!(k.on_key(true), Some(TalkEdge::Down), "the next utterance");
    }

    use std::cell::RefCell;
    use std::rc::Rc;

    use serde_json::json;

    use crate::fakes::{self, FakeMicrophone};
    use crate::media;
    use crate::protocol::{encode, ev};
    use crate::session::ClientConfig;
    use crate::transport::{Incoming, MemTransport, mem_pair};

    /// A started session on an in-memory brain (the brain end is returned).
    fn session() -> (Client<MemTransport>, MemTransport) {
        let (transport, mut brain) = mem_pair();
        let (backends, _) = fakes::backends(None);
        let mut c = Client::new(ClientConfig::new("freefall-windows/test"), transport, backends);
        let created = json!({"session": "s_1", "brain": "test"});
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
            .unwrap();
        c.start(Duration::from_secs(1)).unwrap();
        (c, brain)
    }

    /// Everything the client sent, as (audio frames, event types in order).
    fn sent(brain: &mut MemTransport) -> (Vec<(u32, Vec<u8>)>, Vec<String>) {
        let (mut audio, mut kinds) = (Vec::new(), Vec::new());
        while let Ok(Some(m)) = brain.recv(Duration::from_millis(1)) {
            match m {
                Incoming::Binary(b) => {
                    let (kind, _, seq, payload) = media::decode(&b).unwrap();
                    if kind == media::MediaKind::AudioIn {
                        audio.push((seq, payload.to_vec()));
                        kinds.push("audio".into());
                    }
                }
                Incoming::Text(t) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                    kinds.push(v["type"].as_str().unwrap().to_string());
                }
                Incoming::Closed => break,
            }
        }
        (audio, kinds)
    }

    /// Talk edges handed out one tick at a time; the loop ends after them.
    fn scripted(ticks: Vec<Vec<TalkEdge>>, mic: FakeMicrophone) -> (VoiceIo, Rc<RefCell<usize>>) {
        let left = Rc::new(RefCell::new(ticks.len() + 2));
        let mut ticks = ticks.into_iter();
        let io = VoiceIo {
            talk: Box::new(move || ticks.next().unwrap_or_default()),
            mic: Box::new(mic),
            key_name: "Right Ctrl".into(),
            show: Box::new(|_| {}),
            heard: Box::new(|_| {}),
        };
        (io, left)
    }

    fn countdown(left: Rc<RefCell<usize>>) -> impl FnMut() -> bool {
        move || {
            let mut n = left.borrow_mut();
            *n = n.saturating_sub(1);
            *n > 0
        }
    }

    #[test]
    fn hold_speak_release_sends_chunks_then_audio_end_and_the_mic_closes() {
        let (mut c, mut brain) = session();
        sent(&mut brain);
        let mic = FakeMicrophone {
            batches: [vec![500; 1000], vec![-500; 1000], vec![7; 100]].into(),
            ..Default::default()
        };
        let (open, starts, stops) = (mic.open.clone(), mic.starts.clone(), mic.stops.clone());
        use TalkEdge::{Down, Up};
        let (io, left) = scripted(vec![vec![Down], vec![], vec![Up]], mic);
        let mut lines = Vec::new();
        run_voice(&mut c, io, countdown(left), |l| lines.push(l)).unwrap();
        let (audio, kinds) = sent(&mut brain);
        // 2100 samples: two 40 ms chunks, then the 180-sample tail.
        let sizes: Vec<usize> = audio.iter().map(|(_, p)| p.len()).collect();
        assert_eq!(sizes, vec![1920, 1920, 360]);
        let seqs: Vec<u32> = audio.iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, vec![1, 2, 3], "audio has its own sequence");
        let end = kinds
            .iter()
            .position(|k| k == ev::INPUT_AUDIO_END)
            .expect("audio end sent");
        let last_audio = kinds.iter().rposition(|k| k == "audio").unwrap();
        assert!(last_audio < end, "every chunk goes before input.audio.end: {kinds:?}");
        assert!(
            kinds[..end].contains(&ev::FRAME_META.to_string()),
            "a fresh frame for the request"
        );
        assert_eq!((*starts.borrow(), *stops.borrow(), *open.borrow()), (1, 1, false));
        assert!(lines.iter().any(|l| l.starts_with("listening... release Right Ctrl")));
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("sent 0.1 s of audio, transcribing (loudest ")),
            "{lines:?}"
        );
    }

    #[test]
    fn utterance_after_utterance_and_a_broken_mic_does_not_end_the_run() {
        let (mut c, mut brain) = session();
        sent(&mut brain);
        let mic = FakeMicrophone {
            batches: [vec![900; 960], vec![900; 960]].into(),
            fail_start: Some("no microphone".into()),
            ..Default::default()
        };
        let starts = mic.starts.clone();
        use TalkEdge::{Down, Up};
        let ticks = vec![vec![Down], vec![Up], vec![Down], vec![Up], vec![Down, Up]];
        let (io, left) = scripted(ticks, mic);
        let mut lines = Vec::new();
        run_voice(&mut c, io, countdown(left), |l| lines.push(l)).unwrap();
        assert!(lines.contains(&"microphone: no microphone".to_string()));
        assert_eq!(*starts.borrow(), 2, "pressed again, it opens");
        let (_, kinds) = sent(&mut brain);
        let ends = kinds.iter().filter(|k| *k == ev::INPUT_AUDIO_END).count();
        assert_eq!(ends, 2, "one request per utterance that recorded: {kinds:?}");
    }

    #[test]
    fn brain_events_are_shown_and_esc_twice_ends_the_loop_with_the_mic_closed() {
        use crate::safety::{UserEvent, UserEventKind};
        let (mut c, mut brain) = session();
        let task = json!({"task_id": 1, "state": "active", "title": "type hello"});
        brain
            .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
            .unwrap();
        let cmds = json!({"cmds": [{"cmd_id": "c1", "line": "type \"hello\"", "frame_seq": 1}]});
        c.capture_once().unwrap();
        brain
            .send_text(encode(ev::COMMANDS, Some("s_1"), 1.0, 3, &cmds))
            .unwrap();
        let err = json!({"code": "audio", "message": "No speech heard"});
        brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 4, &err)).unwrap();
        let mut polls = 0;
        c.set_user_monitor(Box::new(move || {
            polls += 1;
            let esc = |t| UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t,
            };
            if polls == 8 {
                vec![esc(5.0), esc(5.2)]
            } else {
                Vec::new()
            }
        }));
        let mic = FakeMicrophone::default();
        let open = mic.open.clone();
        let (io, _) = scripted(vec![vec![], vec![], vec![], vec![TalkEdge::Down]], mic);
        let mut lines = Vec::new();
        run_voice(&mut c, io, || true, |l| lines.push(l)).unwrap();
        assert!(c.stopped());
        assert!(!*open.borrow(), "Esc twice while held closes the microphone");
        for want in [
            "task active: type hello",
            "c1: type \"hello\"",
            "brain: No speech heard (audio)",
        ] {
            assert!(lines.iter().any(|l| l == want), "{want} in {lines:?}");
        }
        assert!(
            lines.iter().any(|l| l.starts_with("c1 ok=true")),
            "dry-run result shown: {lines:?}"
        );
    }

    #[test]
    fn the_release_line_warns_about_silence() {
        let mut r = Recording::new();
        assert!(r.summary().contains("no audio"));
        r.push(&[10; 24_000]);
        assert!(r.summary().contains("near-silence"));
        r.push(&[i16::MIN; 12_000]);
        assert_eq!(r.summary(), "sent 1.5 s of audio, transcribing (loudest 0 dBFS)");
    }
}
