//! The top bar: what it says for each state, and how that is drawn. A dark
//! capsule with a coloured microphone badge, sound bars or a spinner, and the
//! text. OS-neutral and tested on any OS; `win::overlay` owns the window.

use lookpa_client_core::draw::Rect;
use lookpa_client_core::openmic::{Doing, MicState, OpenMicState};
use lookpa_client_core::voice::VoiceState;

use crate::raster::{Canvas, Fonts};

/// A badge at the left of the bar. The words carry the meaning; colour helps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    MicOn,
    LiveMicOn,
    MicOff,
    MicLost,
    /// A confirmation is waiting.
    Ask,
}

impl Chip {
    pub fn words(self) -> &'static str {
        match self {
            Chip::MicOn => "Mic on",
            Chip::LiveMicOn => "LIVE, mic on",
            Chip::MicOff => "Mic off",
            Chip::MicLost => "Mic lost",
            Chip::Ask => "Your OK?",
        }
    }

    fn colour(self) -> u32 {
        match self {
            Chip::MicOn | Chip::LiveMicOn => 0xD936_3EFF,
            Chip::MicOff => 0x5C5A_66FF,
            Chip::MicLost => 0x9A5B_00FF,
            Chip::Ask => 0x7B3F_B5FF,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bar {
    pub chips: Vec<Chip>,
    /// Loudness, 0 to 10, drawn as moving sound bars.
    pub level: Option<u8>,
    pub busy: bool,
    pub text: String,
    /// Small grey text at the right.
    pub hint: String,
}

impl Bar {
    /// Whether it moves on its own and needs redrawing.
    pub fn animated(&self) -> bool {
        self.busy || self.level.is_some()
    }
}

/// Push to talk. `heard` is what was understood for the running task.
pub fn voice_bar(state: VoiceState, key: &str, heard: &str) -> Option<Bar> {
    let bar = match state {
        VoiceState::Idle => return None,
        VoiceState::Listening { level } => Bar {
            chips: vec![Chip::MicOn],
            level: Some(level),
            text: "Listening".into(),
            hint: format!("Release {key} to send"),
            ..Bar::default()
        },
        VoiceState::Transcribing => Bar {
            busy: true,
            text: "Turning speech into text".into(),
            ..Bar::default()
        },
        VoiceState::Working => Bar {
            busy: true,
            text: if heard.is_empty() {
                "Working on it".into()
            } else {
                format!("\u{201C}{heard}\u{201D}")
            },
            hint: "Working".into(),
            ..Bar::default()
        },
    };
    Some(bar)
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The open-microphone modes: the badge always says whether the mic is on.
pub fn open_bar(state: &OpenMicState, mute_key: &str) -> Bar {
    let chip = match (state.mic, &state.live) {
        (MicState::Lost, _) => Chip::MicLost,
        (MicState::Muted, _) => Chip::MicOff,
        (_, Some(_)) => Chip::LiveMicOn,
        (_, None) => Chip::MicOn,
    };
    let level = match state.mic {
        MicState::Open { level } | MicState::Hearing { level } => Some(level),
        _ => None,
    };
    let doing = match (state.doing, state.mic) {
        (Doing::Working, _) if state.mic_open() => "Working. Say \"stop\" to stop",
        (Doing::Working, _) => "Working",
        (Doing::Transcribing, _) => "Turning speech into text",
        (Doing::Nothing, MicState::Hearing { .. }) => "Listening to you",
        (Doing::Nothing, MicState::Open { .. }) => "Just speak",
        (_, MicState::Lost) => "Trying again",
        (Doing::Nothing, _) => "",
    };
    let live = state.live.as_ref().map(|l| {
        let times = format!("{} of {}", clock(l.seconds), clock(l.max_seconds));
        if l.reconnecting {
            format!("{times}, reconnecting")
        } else {
            format!("{times} to {}", l.company)
        }
    });
    let text = [doing.to_string(), live.unwrap_or_default()]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("   ");
    let hint = match state.mic {
        MicState::Lost => String::new(),
        MicState::Muted => format!("{mute_key} = on"),
        _ => format!("{mute_key} = off"),
    };
    Bar {
        chips: vec![chip],
        level,
        busy: state.doing != Doing::Nothing,
        text,
        hint,
    }
}

/// A confirmation question. In the open-microphone modes `mic` stays beside it.
pub fn ask_bar(mic: Option<Chip>, question: &str) -> Bar {
    Bar {
        chips: mic.into_iter().chain([Chip::Ask]).collect(),
        text: question.into(),
        ..Bar::default()
    }
}

const CAPSULE: u32 = 0x1C1B_22F2;
const WHITE: u32 = 0xFFFF_FFFF;
const GREY: u32 = 0xA5A3_B2FF;
const WAVE: u32 = 0xFF9D_A0FF;
const SPIN: u32 = 0xCDBB_FFFF;
const TRACK: u32 = 0x3A38_46FF;
/// How tall each sound bar is compared with the loudest one.
const SHAPE: [f64; 6] = [0.4, 0.9, 0.55, 1.0, 0.7, 0.35];

/// The capsule at `k` pixels per point, no wider than `max_w` pixels: a long
/// text wraps and the capsule grows, so a question is never cut off.
pub fn draw(bar: &Bar, time: f64, fonts: &dyn Fonts, k: f64, max_w: f64) -> Canvas {
    let chips: Vec<_> = bar
        .chips
        .iter()
        .map(|c| (c.colour(), fonts.mask(c.words(), 14.0 * k, max_w, true)))
        .collect();
    let hint = (!bar.hint.is_empty()).then(|| fonts.mask(&bar.hint, 12.0 * k, max_w, false));
    let gap = 12.0 * k;
    let dot = 18.0 * k;
    let chips_w: f64 = chips.iter().map(|(_, m)| m.w as f64 + dot + 14.0 * k + 6.0 * k).sum();
    let wave_w = if bar.level.is_some() { 44.0 * k } else { 0.0 };
    let spin_w = if bar.busy { 20.0 * k } else { 0.0 };
    let hint_w = hint.as_ref().map_or(0.0, |m| m.w as f64);
    let others: f64 = [wave_w, spin_w, hint_w]
        .iter()
        .filter(|w| **w > 0.0)
        .map(|w| w + gap)
        .sum();
    let room = (max_w - 6.0 * k - chips_w - others - 3.0 * gap).max(120.0 * k);
    let text = fonts.mask(&bar.text, 14.0 * k, room, false);
    let used = 6.0 * k + chips_w + others + gap + text.w as f64 + 2.0 * gap;
    let w = used.max(420.0 * k).min(max_w.max(used));
    let h = (44.0 * k).max(text.h as f64 + 20.0 * k);
    let mut c = Canvas::new(w.ceil() as usize, h.ceil() as usize);
    c.fill_round_rect(Rect::new(0.0, 0.0, w, h), 22.0 * k, CAPSULE);

    let mid = h / 2.0;
    let mut x = 6.0 * k;
    for (colour, words) in &chips {
        let chip_w = words.w as f64 + dot + 14.0 * k;
        c.fill_round_rect(Rect::new(x, mid - 16.0 * k, chip_w, 32.0 * k), 16.0 * k, *colour);
        c.fill_ellipse(Rect::new(x + 11.0 * k, mid - 4.0 * k, 8.0 * k, 8.0 * k), WHITE);
        c.text(words, x + 7.0 * k + dot, mid - words.h as f64 / 2.0, WHITE);
        x += chip_w + 6.0 * k;
    }
    x += gap - 6.0 * k;
    if chips.is_empty() {
        x = 2.0 * gap;
    }
    if let Some(level) = bar.level {
        let loud = f64::from(level.min(10)) / 10.0;
        for (i, share) in SHAPE.iter().enumerate() {
            let wobble = 0.75 + 0.25 * (time * 11.0 + i as f64 * 1.7).sin();
            let tall = (4.0 + 24.0 * loud * share * wobble) * k;
            let at = x + i as f64 * 8.0 * k;
            c.fill_round_rect(Rect::new(at, mid - tall / 2.0, 3.5 * k, tall), 1.75 * k, WAVE);
        }
        x += wave_w + gap;
    }
    if bar.busy {
        let ring = Rect::new(x + k, mid - 9.0 * k, 18.0 * k, 18.0 * k);
        c.stroke_ellipse(ring, 3.0 * k, TRACK);
        // The bright quarter goes round once a second.
        let from = time * std::f64::consts::TAU;
        let at = |i: usize| {
            let a = from + i as f64 / 8.0 * std::f64::consts::FRAC_PI_2;
            (x + 10.0 * k + 9.0 * k * a.cos(), mid + 9.0 * k * a.sin())
        };
        let arc: Vec<_> = (0..8).map(|i| (at(i), at(i + 1))).collect();
        c.segments(&arc, 3.0 * k, SPIN);
        x += spin_w + gap;
    }
    c.text(&text, x, mid - text.h as f64 / 2.0, WHITE);
    if let Some(hint) = hint {
        c.text(&hint, w - 2.0 * gap - hint.w as f64, mid - hint.h as f64 / 2.0, GREY);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Mask;

    struct Blocks;
    impl Fonts for Blocks {
        fn measure(&self, text: &str, size: f64, max_w: f64) -> (f64, f64) {
            let w = text.chars().count() as f64 * size / 2.0;
            (w.min(max_w), size * (w / max_w).ceil().max(1.0))
        }
        fn mask(&self, text: &str, size: f64, max_w: f64, _bold: bool) -> Mask {
            let (w, h) = self.measure(text, size, max_w);
            let (w, h) = (w as usize, h as usize);
            Mask {
                w,
                h,
                a: vec![255; w * h],
            }
        }
    }

    fn open(mic: MicState, doing: Doing) -> Bar {
        open_bar(&OpenMicState { mic, doing, live: None }, "F9")
    }

    #[test]
    fn the_bar_says_whether_the_microphone_is_on_in_every_state() {
        let listening = voice_bar(VoiceState::Listening { level: 4 }, "Right Ctrl", "").unwrap();
        assert_eq!(listening.chips, [Chip::MicOn]);
        assert_eq!(listening.hint, "Release Right Ctrl to send");
        assert_eq!(voice_bar(VoiceState::Idle, "k", ""), None);
        let working = voice_bar(VoiceState::Working, "k", "buses").unwrap();
        assert!(working.chips.is_empty() && working.busy && working.text.contains("buses"));

        let quiet = MicState::Open { level: 0 };
        assert_eq!(open(quiet, Doing::Nothing).chips, [Chip::MicOn]);
        assert_eq!(open(quiet, Doing::Working).chips, [Chip::MicOn]);
        assert_eq!(open(MicState::Muted, Doing::Working).chips, [Chip::MicOff]);
        assert_eq!(open(MicState::Lost, Doing::Nothing).chips, [Chip::MicLost]);
        assert_eq!(ask_bar(Some(Chip::MicOn), "ok?").chips, [Chip::MicOn, Chip::Ask]);
    }

    #[test]
    fn it_draws_a_red_badge_moving_sound_and_wraps_a_long_question() {
        let bar = voice_bar(VoiceState::Listening { level: 8 }, "Right Ctrl", "").unwrap();
        let c = draw(&bar, 0.0, &Blocks, 1.0, 1900.0);
        assert_eq!(c.px[0], 0, "rounded corner");
        assert!(c.px.iter().filter(|p| **p == 0xFFD9_363E).count() > 500, "red");
        assert_ne!(draw(&bar, 0.1, &Blocks, 1.0, 1900.0).px, c.px, "the sound moves");

        let long = ask_bar(None, &"press Right Ctrl for yes ".repeat(20));
        let c = draw(&long, 0.0, &Blocks, 1.0, 800.0);
        assert!(c.w <= 800 && c.h > 44, "{}x{}", c.w, c.h);
    }
}
