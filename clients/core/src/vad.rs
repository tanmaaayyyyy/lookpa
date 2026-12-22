//! Voice activity on this computer, for the open-microphone modes: where an
//! utterance starts and ends ([`Vad`], hands-free listening), and what of the
//! microphone may go out while a spoken reply plays ([`EchoGate`], Live).
//!
//! Both only measure loudness of 20 ms frames against the room; no model, no
//! network, nothing is stored beyond a fraction of a second.

use std::collections::VecDeque;

use crate::voice::SAMPLE_RATE;

/// 20 ms of 24 kHz mono.
pub const FRAME: usize = (SAMPLE_RATE / 50) as usize;
/// Digital silence reads as this level.
const SILENT_DB: f32 = -90.0;

/// A frame's loudness (RMS) in dB below full scale.
pub fn rms_db(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return SILENT_DB;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    let rms = (sum / samples.len() as f64).sqrt() / 32768.0;
    (20.0 * rms.max(1e-9).log10()).max(f64::from(SILENT_DB)) as f32
}

/// What [`Vad::push`] found in the audio.
#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// Speech began; the samples include a little from before it.
    Start(Vec<i16>),
    /// The utterance goes on.
    More(Vec<i16>),
    /// It ended (a pause, or [`Vad::MAX_FRAMES`]).
    End,
}

/// Finds utterances in a continuous microphone stream. It follows the room's
/// noise, so a fan is not speech and a quiet voice in a quiet room is.
#[derive(Debug)]
pub struct Vad {
    pending: Vec<i16>,
    /// The last frames before speech, handed out with [`Heard::Start`].
    before: VecDeque<Vec<i16>>,
    /// Which of the last few frames were loud.
    recent: VecDeque<bool>,
    noise_db: f32,
    /// Frames in the running utterance; None between utterances.
    speaking: Option<u32>,
    quiet: u32,
}

impl Default for Vad {
    fn default() -> Self {
        Vad {
            pending: Vec::new(),
            before: VecDeque::new(),
            recent: VecDeque::new(),
            noise_db: -55.0,
            speaking: None,
            quiet: 0,
        }
    }
}

impl Vad {
    /// 300 ms kept from before the first loud frame (a soft "s" or "h").
    const BEFORE: usize = 15;
    /// Speech starts when 4 of the last 6 frames are loud: a key press or a
    /// click is shorter, the word "stop" is longer.
    const WINDOW: usize = 6;
    const LOUD_IN_WINDOW: usize = 4;
    /// 700 ms of quiet ends an utterance.
    const QUIET_FRAMES: u32 = 35;
    /// 45 s: music or a TV cannot record without end.
    pub const MAX_FRAMES: u32 = 45 * 50;
    /// Never speech below this, however quiet the room.
    const MIN_DB: f32 = -50.0;

    pub fn speaking(&self) -> bool {
        self.speaking.is_some()
    }

    pub fn push(&mut self, samples: &[i16]) -> Vec<Heard> {
        self.pending.extend_from_slice(samples);
        let full = self.pending.len() / FRAME * FRAME;
        let ready: Vec<i16> = self.pending.drain(..full).collect();
        ready.chunks_exact(FRAME).filter_map(|f| self.frame(f)).collect()
    }

    fn frame(&mut self, frame: &[i16]) -> Option<Heard> {
        let db = rms_db(frame);
        // Down quickly, up slowly; very slowly during speech, so a noise that
        // stays (a fan switched on) becomes the room after some seconds.
        let rate = match (db < self.noise_db, self.speaking) {
            (true, _) => 0.2,
            (false, None) => 0.02,
            (false, Some(_)) => 0.003,
        };
        self.noise_db += (db - self.noise_db) * rate;
        match self.speaking {
            None => self.waiting(frame, db),
            Some(n) => Some(self.talking(frame, db, n)),
        }
    }

    fn waiting(&mut self, frame: &[i16], db: f32) -> Option<Heard> {
        self.recent.push_back(db > (self.noise_db + 9.0).max(Self::MIN_DB));
        if self.recent.len() > Self::WINDOW {
            self.recent.pop_front();
        }
        self.before.push_back(frame.to_vec());
        if self.before.len() > Self::BEFORE + Self::WINDOW {
            self.before.pop_front();
        }
        if self.recent.iter().filter(|l| **l).count() < Self::LOUD_IN_WINDOW {
            return None;
        }
        self.speaking = Some(0);
        self.quiet = 0;
        self.recent.clear();
        Some(Heard::Start(
            std::mem::take(&mut self.before).into_iter().flatten().collect(),
        ))
    }

    fn talking(&mut self, frame: &[i16], db: f32, frames: u32) -> Heard {
        let quiet = db < (self.noise_db + 6.0).max(Self::MIN_DB - 3.0);
        self.quiet = if quiet { self.quiet + 1 } else { 0 };
        if self.quiet >= Self::QUIET_FRAMES || frames >= Self::MAX_FRAMES {
            self.speaking = None;
            return Heard::End;
        }
        self.speaking = Some(frames + 1);
        Heard::More(frame.to_vec())
    }
}

/// What may be sent of the microphone while a reply plays on the speakers.
#[derive(Debug, Default, PartialEq)]
pub struct Gated {
    /// Same length as what came in; silence where only the reply was heard.
    pub samples: Vec<i16>,
    /// The user talks over the reply: stop playing it.
    pub barge_in: bool,
}

/// Keeps the spoken reply out of the microphone stream. While the reply plays
/// the stream is silence, unless the user is clearly louder than the reply's
/// own echo, whose strength is learned at the start of each reply.
#[derive(Debug, Default)]
pub struct EchoGate {
    pending: Vec<i16>,
    held: VecDeque<Vec<i16>>,
    /// Frames since this reply began to play; None while nothing plays.
    playing: Option<u32>,
    /// Echo level minus playback level, in dB.
    coupling: f32,
    loud: u32,
    /// The user is talking over this reply: everything goes out.
    open: bool,
    /// Frames of silence still owed after the reply (the room's tail).
    tail: u32,
}

impl EchoGate {
    /// The first 500 ms of a reply teach how loud its echo is.
    const LEARN: u32 = 25;
    const OVER_ECHO_DB: f32 = 8.0;
    const MIN_DB: f32 = -42.0;
    /// 160 ms of clearly louder sound is the user talking.
    const LOUD_FRAMES: u32 = 8;
    /// 300 ms kept, so the interrupting word is not cut.
    const HELD: usize = 15;
    const TAIL: u32 = 12;

    /// `playback_db`: how loud the reply is right now, None when none plays.
    pub fn push(&mut self, samples: &[i16], playback_db: Option<f32>) -> Gated {
        self.pending.extend_from_slice(samples);
        let full = self.pending.len() / FRAME * FRAME;
        let ready: Vec<i16> = self.pending.drain(..full).collect();
        let mut out = Gated::default();
        for frame in ready.chunks_exact(FRAME) {
            self.frame(frame, playback_db, &mut out);
        }
        out
    }

    fn frame(&mut self, frame: &[i16], playback_db: Option<f32>, out: &mut Gated) {
        let Some(play) = playback_db else {
            self.after(frame, out);
            return;
        };
        let n = self.playing.map_or(0, |n| n + 1);
        if n == 0 {
            self.coupling = -60.0;
            self.loud = 0;
            self.open = false;
            self.held.clear();
        }
        self.playing = Some(n);
        self.tail = Self::TAIL;
        if self.open {
            out.samples.extend_from_slice(frame);
            return;
        }
        let db = rms_db(frame);
        let over = db > (play + self.coupling + Self::OVER_ECHO_DB).max(Self::MIN_DB);
        if n < Self::LEARN {
            self.coupling = self.coupling.max(db - play);
        } else if over {
            self.loud += 1;
        } else {
            self.loud = self.loud.saturating_sub(1);
            // Speech during the lesson must not shut the user out for good.
            self.coupling = (self.coupling - 0.06).max(db - play);
        }
        self.held.push_back(frame.to_vec());
        if self.held.len() > Self::HELD {
            self.held.pop_front();
        }
        if self.loud < Self::LOUD_FRAMES {
            out.samples.resize(out.samples.len() + frame.len(), 0);
            return;
        }
        self.open = true;
        out.barge_in = true;
        out.samples.extend(std::mem::take(&mut self.held).into_iter().flatten());
    }

    /// Nothing plays: a short tail of silence (unless the user interrupted),
    /// then the microphone as it is.
    fn after(&mut self, frame: &[i16], out: &mut Gated) {
        self.playing = None;
        if self.tail > 0 && !self.open {
            self.tail -= 1;
            out.samples.resize(out.samples.len() + frame.len(), 0);
            return;
        }
        self.tail = 0;
        self.open = false;
        out.samples.extend_from_slice(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ms` of a voice-like tone at `db` RMS.
    fn tone(ms: usize, db: f32) -> Vec<i16> {
        let amp = 10f32.powf(db / 20.0) * 32768.0 * std::f32::consts::SQRT_2;
        (0..ms * SAMPLE_RATE as usize / 1000)
            .map(|i| (amp * (i as f32 * 0.0576).sin()) as i16)
            .collect()
    }

    fn feed(v: &mut Vad, audio: &[i16]) -> Vec<Heard> {
        // Odd batch sizes, as a sound card gives them.
        audio.chunks(331).flat_map(|b| v.push(b)).collect()
    }

    fn starts(h: &[Heard]) -> usize {
        h.iter().filter(|h| matches!(h, Heard::Start(_))).count()
    }
    fn ends(h: &[Heard]) -> usize {
        h.iter().filter(|h| matches!(h, Heard::End)).count()
    }

    #[test]
    fn an_utterance_starts_ends_after_a_pause_and_keeps_its_first_sound() {
        let mut v = Vad::default();
        assert!(feed(&mut v, &tone(1000, -65.0)).is_empty(), "a quiet room is nothing");
        let h = feed(&mut v, &[tone(400, -25.0), tone(300, -65.0), tone(400, -25.0)].concat());
        assert_eq!((starts(&h), ends(&h)), (1, 0), "a short pause does not cut it");
        let Heard::Start(first) = &h[0] else { panic!("{h:?}") };
        assert!(first.len() >= FRAME * 15, "300 ms from before: {}", first.len());
        assert_eq!(ends(&feed(&mut v, &tone(900, -65.0))), 1);
        assert!(!v.speaking());
    }

    #[test]
    fn a_short_stop_is_speech_and_a_click_is_not() {
        let mut v = Vad::default();
        feed(&mut v, &tone(500, -65.0));
        assert_eq!(starts(&feed(&mut v, &tone(40, -15.0))), 0, "a key press");
        assert_eq!(starts(&feed(&mut v, &tone(500, -65.0))), 0);
        assert_eq!(starts(&feed(&mut v, &tone(220, -35.0))), 1, "a short, quiet word");
    }

    #[test]
    fn steady_noise_becomes_the_room_and_a_voice_over_it_is_still_heard() {
        let mut v = Vad::default();
        feed(&mut v, &tone(500, -65.0));
        feed(&mut v, &tone(20_000, -42.0)); // a fan is switched on
        assert!(!v.speaking(), "the fan does not record without end");
        assert_eq!(starts(&feed(&mut v, &tone(5_000, -42.0))), 0);
        assert_eq!(starts(&feed(&mut v, &tone(400, -24.0))), 1);
    }

    #[test]
    fn endless_sound_is_cut_at_the_limit() {
        let mut v = Vad::default();
        // Loud and quiet in turn, like music, never 700 ms quiet.
        let bar = [tone(300, -20.0), tone(200, -60.0)].concat();
        let h: Vec<Heard> = (0..100).flat_map(|_| feed(&mut v, &bar)).collect();
        assert!(ends(&h) >= 1);
    }

    fn quietest(samples: &[i16]) -> bool {
        samples.iter().all(|s| *s == 0)
    }

    #[test]
    fn the_replys_echo_never_goes_out() {
        let mut g = EchoGate::default();
        for ms in [500, 2000] {
            let out = g.push(&tone(ms, -30.0), Some(-20.0));
            assert!(quietest(&out.samples) && !out.barge_in, "echo at -10 dB");
            assert_eq!(out.samples.len(), tone(ms, -30.0).len(), "the stream keeps its pace");
        }
        assert!(quietest(&g.push(&tone(200, -35.0), None).samples), "the room's tail");
        g.push(&tone(60, -35.0), None);
        assert!(
            !quietest(&g.push(&tone(100, -30.0), None).samples),
            "then the user again"
        );
    }

    #[test]
    fn talking_over_the_reply_opens_the_gate_with_the_first_word() {
        let mut g = EchoGate::default();
        g.push(&tone(1000, -34.0), Some(-20.0));
        let out = g.push(&tone(400, -18.0), Some(-20.0));
        assert!(out.barge_in);
        let sent = out.samples.iter().filter(|s| **s != 0).count();
        assert!(sent > tone(350, -18.0).len(), "nothing of the word is lost: {sent}");
        assert!(!g.push(&tone(100, -18.0), Some(-20.0)).barge_in, "said once");
        assert!(!quietest(&g.push(&tone(100, -30.0), None).samples), "no tail after it");
    }

    #[test]
    fn with_headphones_a_normal_voice_interrupts() {
        let mut g = EchoGate::default();
        g.push(&tone(1000, -70.0), Some(-15.0));
        assert!(g.push(&tone(300, -36.0), Some(-15.0)).barge_in);
    }
}
