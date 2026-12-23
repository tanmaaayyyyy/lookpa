//! Buddy, the small companion that follows the pointer and shows what LookPa
//! is doing: which look goes with which state, and how each look is drawn.
//! OS-neutral and tested on any OS; `win::buddy` owns the window.
//!
//! Drawn on a 90 x 92 grid, scaled by the monitor's DPI. It adds to the text
//! badge, which still says whether the microphone is on.

use lookpa_client_core::draw::{Pt, Rect};
use lookpa_client_core::openmic::{Doing, MicState, OpenMicState};
use lookpa_client_core::voice::VoiceState;

use crate::raster::{Canvas, Fonts};

pub const GRID_W: f64 = 90.0;
pub const GRID_H: f64 = 92.0;

/// Set by the tray for the client it starts: Buddy is then visible to screen
/// recorders. Off unless it is exactly "1".
pub const IN_RECORDINGS_ENV: &str = "LOOKPA_BUDDY_IN_RECORDINGS";

pub fn in_recordings(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "1")
}

/// How long the hop and the sweat drop stay after a task ends, in seconds.
const DONE_FOR: f64 = 2.5;
const PROBLEM_FOR: f64 = 4.0;

/// Brain error codes that are not a problem with a task: a cough, an empty
/// press, or speaking while it is still busy.
const HARMLESS: [&str; 4] = ["audio", "audio_busy", "audio_empty", "busy"];

/// What the bubble says: what went wrong, and what to do about it.
pub type Trouble = (&'static str, &'static str);

const MIC_GONE: Trouble = ("Microphone is gone", "Plug it in again");

/// A brain error in a few words. Only these fixed texts are ever shown, never
/// the error itself, which can carry paths or what a model wrote.
pub fn trouble(code: &str, message: &str) -> Trouble {
    let m = message.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    if has(&["signed out", "sign in", "not signed", "log in"]) {
        ("Claude is signed out", "Sign in from the tray")
    } else if has(&["usage limit", "rate limit", "quota"]) {
        ("Usage limit reached", "Try again later")
    } else {
        match code {
            "missing_key" => ("No API key set", "Add one, then restart"),
            "timeout" => ("That took too long", "Ask again"),
            "instant" => ("That command failed", "Ask again"),
            "insert" => ("Couldn't type it in", "Click the box, try again"),
            "task" => ("The task failed", "Ask again, or check log"),
            _ => ("Something went wrong", "Check the log"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Idle,
    Listening,
    Working,
    Done,
    Problem,
}

/// What the badge states say, before a task's ending is taken into account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Idle,
    Listening,
    Working,
    /// The microphone went away.
    Lost,
}

pub fn voice_base(state: VoiceState) -> Base {
    match state {
        VoiceState::Idle => Base::Idle,
        VoiceState::Listening { .. } => Base::Listening,
        VoiceState::Transcribing | VoiceState::Working => Base::Working,
    }
}

pub fn open_base(state: &OpenMicState) -> Base {
    match (state.mic, state.doing) {
        (MicState::Lost, _) => Base::Lost,
        (MicState::Hearing { .. }, _) => Base::Listening,
        (_, Doing::Working | Doing::Transcribing) => Base::Working,
        _ => Base::Idle,
    }
}

/// The look over time. Times are seconds on any steady clock.
#[derive(Debug, Clone, Copy)]
pub struct Mood {
    base: Base,
    /// How the last task ended, not shown yet: Done or Problem.
    ending: Option<Look>,
    /// What the last brain error was.
    trouble: Option<Trouble>,
    /// Done or Problem being shown, and since when.
    flash: Option<(Look, f64)>,
    /// When the base last changed.
    since: f64,
}

impl Default for Mood {
    fn default() -> Self {
        Mood {
            base: Base::Idle,
            ending: None,
            trouble: None,
            flash: None,
            since: 0.0,
        }
    }
}

impl Mood {
    pub fn set_base(&mut self, base: Base, now: f64) {
        if base == self.base {
            return;
        }
        self.base = base;
        self.since = now;
        match base {
            Base::Idle => self.show_ending(now),
            // A new request or task: the last one's ending is old news.
            Base::Listening | Base::Working => self.flash = None,
            Base::Lost => {}
        }
    }

    /// A console line of the client. The brain's events reach Buddy this way:
    /// `task <state>: <title>` and `brain: <message> (<code>)`.
    pub fn note(&mut self, line: &str, now: f64) {
        if line.starts_with("task active: ") {
            self.ending = None;
            return;
        }
        if line.starts_with("task done: ") {
            self.ending.get_or_insert(Look::Done);
        } else if let Some(rest) = line.strip_prefix("brain: ") {
            let code = rest.rsplit_once(" (").and_then(|(_, c)| c.strip_suffix(')'));
            if code.is_none_or(|c| HARMLESS.contains(&c)) {
                return;
            }
            self.ending = Some(Look::Problem);
            let message = rest.rsplit_once(" (").map_or(rest, |(m, _)| m);
            self.trouble = Some(trouble(code.unwrap_or_default(), message));
        } else {
            // "task stopped: ..." alone is the user's own stop; a failure has
            // sent its error line first.
            return;
        }
        if self.base == Base::Idle {
            self.show_ending(now);
        }
    }

    fn show_ending(&mut self, now: f64) {
        if let Some(look) = self.ending.take() {
            self.flash = Some((look, now));
        }
    }

    /// What to say beside Buddy now: only while it shows a problem.
    pub fn bubble(&self, now: f64) -> Option<Trouble> {
        match (self.base, self.look(now).0) {
            (Base::Lost, _) => Some(MIC_GONE),
            (_, Look::Problem) => self.trouble,
            _ => None,
        }
    }

    /// The look now, and for how long it has been on.
    pub fn look(&self, now: f64) -> (Look, f64) {
        match self.base {
            Base::Listening => return (Look::Listening, now - self.since),
            Base::Working => return (Look::Working, now - self.since),
            Base::Lost => return (Look::Problem, now - self.since),
            Base::Idle => {}
        }
        if let Some((look, at)) = self.flash {
            let lasts = if look == Look::Done { DONE_FOR } else { PROBLEM_FOR };
            if now - at < lasts {
                return (look, now - at);
            }
        }
        (Look::Idle, now - self.since)
    }
}

/// Where the window goes: below and right of the pointer, flipped to the
/// other side where that would leave the monitor.
pub fn place(cursor: (i32, i32), size: (i32, i32), monitor: [i32; 4], scale: f64) -> (i32, i32) {
    let gap = |g: f64| (g * scale).round() as i32;
    let axis = |at: i32, len: i32, lo: i32, hi: i32, after: i32| {
        let p = if at + after + len <= hi {
            at + after
        } else {
            at - after - len
        };
        p.clamp(lo, (hi - len).max(lo))
    };
    (
        axis(cursor.0, size.0, monitor[0], monitor[2], gap(14.0)),
        axis(cursor.1, size.1, monitor[1], monitor[3], gap(16.0)),
    )
}

/// Whether the bubble goes on Buddy's left: it stays on the side away from
/// the pointer, unless that would leave the monitor.
pub fn bubble_on_left(buddy_x: i32, cursor_x: i32, buddy_w: i32, bubble_w: i32, monitor: [i32; 4]) -> bool {
    buddy_x < cursor_x || buddy_x + buddy_w + bubble_w > monitor[2]
}

// ------------------------------------------------------------------ drawing

const BUBBLE: u32 = 0xFFE4_DFFF;
const BUBBLE_TITLE: u32 = 0x4A1B_0CFF;
const BUBBLE_HINT: u32 = 0x993C_1DFF;

/// The error bubble, as tall as Buddy's picture, its tail toward Buddy.
pub fn draw_bubble(said: Trouble, fonts: &dyn Fonts, k: f64, on_left: bool) -> Canvas {
    let title = fonts.mask(said.0, 15.0 * k, 400.0 * k, true);
    let hint = fonts.mask(said.1, 13.0 * k, 400.0 * k, false);
    let (pad, tail) = (14.0 * k, 12.0 * k);
    let card_w = title.w.max(hint.w) as f64 + 2.0 * pad;
    let card_h = (title.h + hint.h) as f64 + 1.5 * pad;
    let h = (GRID_H * k).round();
    let mut c = Canvas::new((card_w + tail).ceil() as usize, h as usize);
    let x = if on_left { 0.0 } else { tail };
    let y = ((h - card_h) / 2.0).max(0.0);
    c.fill_round_rect(Rect::new(x, y, card_w, card_h), 14.0 * k, BUBBLE);
    let mid = y + card_h / 2.0;
    let (tip, base) = if on_left {
        (card_w + tail, card_w - 1.0)
    } else {
        (0.0, tail + 1.0)
    };
    c.fill_polygon(
        &[(tip, mid + 4.0 * k), (base, mid - 7.0 * k), (base, mid + 7.0 * k)],
        BUBBLE,
    );
    c.text(&title, x + pad, y + 0.75 * pad, BUBBLE_TITLE);
    c.text(&hint, x + pad, y + 0.75 * pad + title.h as f64, BUBBLE_HINT);
    c
}

/// Buddy and its bubble as one picture, so one window shows both and both are
/// hidden from captures together.
pub fn beside(buddy: &Canvas, bubble: &Canvas, on_left: bool) -> Canvas {
    let mut out = Canvas::new(buddy.w + bubble.w, buddy.h.max(bubble.h));
    let (buddy_x, bubble_x) = if on_left { (bubble.w, 0) } else { (0, buddy.w) };
    for (src, x) in [(buddy, buddy_x), (bubble, bubble_x)] {
        for row in 0..src.h {
            let to = row * out.w + x;
            out.px[to..to + src.w].copy_from_slice(&src.px[row * src.w..(row + 1) * src.w]);
        }
    }
    out
}

const LAVENDER: u32 = 0xCDBB_FFFF;
const CORAL: u32 = 0xFFB4_A8FF;
const INK: u32 = 0x2C21_50FF;
const WHITE: u32 = 0xFFFF_FFFF;
const PINK: u32 = 0xFF8F_A8FF;
const SHADOW: u32 = 0x2C21_5033;
const SCREEN: u32 = 0x5A58_73FF;
const DECK: u32 = 0x8A88_A3FF;
const HANDS: u32 = 0xB49C_F5FF;
const AMBER: u32 = 0xEF9F_27FF;
const SWEAT: u32 = 0x9FD4_F5FF;

/// The dome: a start point and four cubic curves.
const BODY_START: Pt = (45.0, 24.0);
const BODY: [[Pt; 3]; 4] = [
    [(64.0, 24.0), (73.0, 39.0), (73.0, 54.0)],
    [(73.0, 69.0), (62.0, 75.0), (45.0, 75.0)],
    [(28.0, 75.0), (17.0, 69.0), (17.0, 54.0)],
    [(17.0, 39.0), (26.0, 24.0), (45.0, 24.0)],
];
const CURVE_STEPS: usize = 14;

fn quad(a: Pt, c: Pt, b: Pt) -> Vec<Pt> {
    (0..=CURVE_STEPS)
        .map(|i| {
            let t = i as f64 / CURVE_STEPS as f64;
            let u = 1.0 - t;
            (
                u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
            )
        })
        .collect()
}

fn body() -> Vec<Pt> {
    let mut from = BODY_START;
    let mut out = Vec::new();
    for [c1, c2, to] in BODY {
        for i in 0..CURVE_STEPS {
            let t = i as f64 / CURVE_STEPS as f64;
            let u = 1.0 - t;
            let at = |p0: f64, p1: f64, p2: f64, p3: f64| {
                u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
            };
            out.push((at(from.0, c1.0, c2.0, to.0), at(from.1, c1.1, c2.1, to.1)));
        }
        from = to;
    }
    out
}

/// Draws in grid units: everything is scaled by `k` and passed through the
/// body's squish (around its bottom) and hop.
struct Pen<'a> {
    c: &'a mut Canvas,
    k: f64,
    sx: f64,
    sy: f64,
    lift: f64,
}

impl Pen<'_> {
    fn at(&self, p: Pt) -> Pt {
        (
            (45.0 + (p.0 - 45.0) * self.sx) * self.k,
            (75.0 + (p.1 - 75.0) * self.sy - self.lift) * self.k,
        )
    }

    fn boxed(&self, cx: f64, cy: f64, rx: f64, ry: f64) -> Rect {
        let (x, y) = self.at((cx, cy));
        let (rx, ry) = (rx * self.sx * self.k, ry * self.sy * self.k);
        Rect::new(x - rx, y - ry, 2.0 * rx, 2.0 * ry)
    }

    fn ellipse(&mut self, cx: f64, cy: f64, rx: f64, ry: f64, color: u32) {
        let r = self.boxed(cx, cy, rx, ry);
        self.c.fill_ellipse(r, color);
    }

    fn shape(&mut self, pts: &[Pt], color: u32) {
        let pts: Vec<Pt> = pts.iter().map(|p| self.at(*p)).collect();
        self.c.fill_polygon(&pts, color);
    }

    fn line(&mut self, pts: &[Pt], width: f64, color: u32) {
        let segs: Vec<(Pt, Pt)> = pts.windows(2).map(|p| (self.at(p[0]), self.at(p[1]))).collect();
        self.c.segments(&segs, width * self.k, color);
    }
}

/// The picture of `look`, `t` seconds after it began, at `k` pixels per grid
/// unit. `clock` drives the idle squish and blink across looks.
pub fn draw(look: Look, t: f64, clock: f64, k: f64) -> Canvas {
    let mut c = Canvas::new((GRID_W * k).round() as usize, (GRID_H * k).round() as usize);
    let squish = if look == Look::Idle {
        (clock * std::f64::consts::TAU / 1.8).sin()
    } else {
        0.0
    };
    let lift = if look == Look::Done {
        (t * std::f64::consts::PI / 0.45).sin().abs() * 8.0
    } else {
        0.0
    };
    let mut ground = Pen {
        c: &mut c,
        k,
        sx: 1.0,
        sy: 1.0,
        lift: 0.0,
    };
    ground.ellipse(45.0, 80.0, 24.0 - lift * 0.6, 4.0, SHADOW);
    if look == Look::Listening {
        // Two rings, half a beat apart, moving outward and fading.
        for offset in [0.0, 0.5] {
            let p = (t / 1.2 + offset).fract();
            let r = 30.0 + 14.0 * p;
            let ring = ground.boxed(45.0, 50.0, r, r);
            let alpha = ((1.0 - p) * 230.0) as u32;
            ground.c.stroke_ellipse(ring, 2.5 * k, (PINK & !0xFF) | alpha);
        }
    }

    let mut p = Pen {
        c: &mut c,
        k,
        sx: 1.0 - 0.025 * squish,
        sy: 1.0 + 0.035 * squish,
        lift,
    };
    p.shape(&body(), if look == Look::Problem { CORAL } else { LAVENDER });
    face(&mut p, look, clock);
    match look {
        Look::Working => laptop(&mut p, t),
        Look::Done => {
            sparkle(&mut p, 14.0, 30.0, 7.0);
            sparkle(&mut p, 76.0, 24.0, 5.5);
        }
        Look::Problem => {
            let mut drop = quad((72.0, 24.0), (65.0, 36.0), (72.0, 39.0));
            drop.extend(quad((72.0, 39.0), (79.0, 36.0), (72.0, 24.0)));
            p.shape(&drop, SWEAT);
        }
        Look::Idle | Look::Listening => {}
    }
    c
}

fn face(p: &mut Pen, look: Look, clock: f64) {
    for cx in [27.0, 63.0] {
        p.ellipse(cx, 58.0, 5.5, 3.2, PINK);
    }
    // A blink at the end of every 3.2 s.
    let blink = look == Look::Idle && clock.rem_euclid(3.2) > 3.06;
    for cx in [35.0, 55.0] {
        if look == Look::Done {
            p.line(&quad((cx - 6.0, 52.0), (cx, 43.0), (cx + 6.0, 52.0)), 2.8, INK);
        } else if blink {
            p.line(&[(cx - 5.5, 50.0), (cx + 5.5, 50.0)], 2.4, INK);
        } else {
            let r = if look == Look::Listening { 8.0 } else { 6.8 };
            p.ellipse(cx, 50.0, r, r, INK);
            p.ellipse(cx + 2.3, 47.6, 2.7, 2.7, WHITE);
            p.ellipse(cx - 2.2, 52.6, 1.2, 1.2, WHITE);
        }
    }
    match look {
        Look::Listening => p.ellipse(45.0, 62.0, 3.4, 3.4, INK),
        Look::Done => p.shape(&quad((39.0, 59.0), (45.0, 71.0), (51.0, 59.0)), INK),
        Look::Problem => {
            p.line(&quad((40.0, 64.0), (45.0, 58.0), (50.0, 64.0)), 2.2, INK);
            // Worried brows: the inner ends go up.
            p.line(&[(29.0, 41.0), (39.0, 37.0)], 2.4, INK);
            p.line(&[(61.0, 41.0), (51.0, 37.0)], 2.4, INK);
        }
        Look::Idle | Look::Working => {
            let mut w = quad((40.0, 60.0), (42.5, 64.0), (45.0, 60.0));
            w.extend(quad((45.0, 60.0), (47.5, 64.0), (50.0, 60.0)));
            p.line(&w, 2.0, INK);
        }
    }
}

fn laptop(p: &mut Pen, t: f64) {
    // The screen's rounded rectangle, then the deck in front of it.
    let (x, y) = p.at((26.0, 63.0));
    p.c.fill_round_rect(Rect::new(x, y, 38.0 * p.sx * p.k, 22.0 * p.sy * p.k), 3.0 * p.k, SCREEN);
    p.ellipse(45.0, 74.0, 2.6, 2.6, LAVENDER);
    p.shape(&[(17.0, 85.0), (73.0, 85.0), (70.0, 90.0), (20.0, 90.0)], DECK);
    // The hands tap in turn.
    let tap = if (t / 0.16) as u64 % 2 == 0 { 3.0 } else { 0.0 };
    p.ellipse(22.0, 81.0 - tap, 5.5, 4.5, HANDS);
    p.ellipse(68.0, 81.0 - (3.0 - tap), 5.5, 4.5, HANDS);
}

fn sparkle(p: &mut Pen, x: f64, y: f64, r: f64) {
    let i = r * 0.28;
    p.shape(
        &[
            (x, y - r),
            (x + i, y - i),
            (x + r, y),
            (x + i, y + i),
            (x, y + r),
            (x - i, y + i),
            (x - r, y),
            (x - i, y - i),
        ],
        AMBER,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(mic: MicState, doing: Doing) -> OpenMicState {
        OpenMicState { mic, doing, live: None }
    }

    #[test]
    fn every_state_has_its_look() {
        assert_eq!(voice_base(VoiceState::Idle), Base::Idle);
        assert_eq!(voice_base(VoiceState::Listening { level: 4 }), Base::Listening);
        assert_eq!(voice_base(VoiceState::Transcribing), Base::Working);
        assert_eq!(voice_base(VoiceState::Working), Base::Working);
        let quiet = MicState::Open { level: 0 };
        assert_eq!(open_base(&open(quiet, Doing::Nothing)), Base::Idle);
        assert_eq!(open_base(&open(MicState::Muted, Doing::Nothing)), Base::Idle);
        assert_eq!(open_base(&open(MicState::Muted, Doing::Working)), Base::Working);
        assert_eq!(open_base(&open(quiet, Doing::Transcribing)), Base::Working);
        let hearing = MicState::Hearing { level: 6 };
        assert_eq!(open_base(&open(hearing, Doing::Working)), Base::Listening);
        assert_eq!(open_base(&open(MicState::Lost, Doing::Nothing)), Base::Lost);
    }

    fn worked(lines: &[&str]) -> Look {
        let mut m = Mood::default();
        m.set_base(Base::Working, 1.0);
        for line in lines {
            m.note(line, 2.0);
        }
        assert_eq!(m.look(2.0).0, Look::Working, "the ending waits for the work to stop");
        m.set_base(Base::Idle, 3.0);
        m.look(3.1).0
    }

    #[test]
    fn a_task_ends_in_a_hop_or_a_sweat_drop_and_your_own_stop_in_neither() {
        assert_eq!(worked(&["task active: a", "task done: a"]), Look::Done);
        assert_eq!(
            worked(&["task active: a", "brain: it got stuck (stuck)", "task stopped: a"]),
            Look::Problem
        );
        // A later "done" line never hides a failure.
        assert_eq!(
            worked(&["brain: took too long (timeout)", "task done: a"]),
            Look::Problem
        );
        assert_eq!(worked(&["task active: a", "task stopped: a"]), Look::Idle);
        assert_eq!(worked(&["brain: No speech heard (audio)"]), Look::Idle);
        // What a model says cannot pass for a task ending.
        assert_eq!(worked(&["say: task done: a"]), Look::Idle);
    }

    #[test]
    fn an_ending_goes_away_and_a_new_request_clears_it() {
        let mut m = Mood::default();
        m.note("brain: no key (missing_key)", 0.0);
        assert_eq!(m.look(1.0).0, Look::Problem);
        assert_eq!(m.look(PROBLEM_FOR + 0.1).0, Look::Idle);
        m.note("task done: a", 10.0);
        assert_eq!(m.look(10.5).0, Look::Done);
        m.set_base(Base::Listening, 11.0);
        assert_eq!(m.look(11.0).0, Look::Listening);
        m.set_base(Base::Idle, 11.2);
        assert_eq!(m.look(11.3).0, Look::Idle);
    }

    fn count(c: &Canvas, argb: u32) -> usize {
        c.px.iter().filter(|p| **p == argb).count()
    }

    const P_LAVENDER: u32 = 0xFFCD_BBFF;

    #[test]
    fn each_look_is_drawn_with_its_own_parts() {
        let idle = draw(Look::Idle, 0.0, 0.0, 1.0);
        assert_eq!((idle.w, idle.h), (90, 92));
        assert_eq!(idle.px[0], 0, "the corner is see-through");
        assert_eq!(idle.px[35 * 90 + 45], P_LAVENDER, "the body");
        assert_eq!(idle.px[50 * 90 + 34], 0xFF2C_2150, "an eye");
        assert_eq!(count(&idle, 0xFF5A_5873), 0, "no laptop");

        let working = draw(Look::Working, 0.0, 0.0, 1.0);
        assert!(count(&working, 0xFF5A_5873) > 500, "the laptop screen");
        assert!(count(&working, 0xFF8A_88A3) > 150, "the deck");
        assert_ne!(draw(Look::Working, 0.17, 0.0, 1.0).px, working.px, "the hands move");

        let done = draw(Look::Done, 0.0, 0.0, 1.0);
        assert!(count(&done, 0xFFEF_9F27) > 10, "sparkles");
        assert_eq!(done.px[50 * 90 + 35], P_LAVENDER, "closed eyes");
        let mid_hop = draw(Look::Done, 0.225, 0.0, 1.0);
        assert_eq!(idle.px[20 * 90 + 45], 0);
        assert_eq!(mid_hop.px[20 * 90 + 45], P_LAVENDER, "it hops");

        let problem = draw(Look::Problem, 0.0, 0.0, 1.0);
        assert_eq!(problem.px[30 * 90 + 45], 0xFFFF_B4A8, "coral body");
        assert!(count(&problem, 0xFF9F_D4F5) > 20, "the sweat drop");

        let listening = draw(Look::Listening, 0.0, 0.0, 1.0);
        assert!(listening.px[50 * 90 + 15] >> 24 > 0, "the ring is outside the body");
        assert_eq!(idle.px[50 * 90 + 15], 0);
    }

    struct Blocks;
    impl Fonts for Blocks {
        fn measure(&self, text: &str, size: f64, _max_w: f64) -> (f64, f64) {
            (text.len() as f64 * size / 2.0, size)
        }
        fn mask(&self, text: &str, size: f64, max_w: f64, _bold: bool) -> crate::raster::Mask {
            let (w, h) = self.measure(text, size, max_w);
            let (w, h) = (w as usize, h as usize);
            crate::raster::Mask {
                w,
                h,
                a: vec![255; w * h],
            }
        }
    }

    #[test]
    fn a_problem_says_what_it_is_in_fixed_words_and_then_goes() {
        let mut m = Mood::default();
        assert_eq!(m.bubble(0.0), None);
        m.note("brain: C:\\secret claude is signed out (task)", 0.0);
        assert_eq!(m.bubble(1.0), Some(("Claude is signed out", "Sign in from the tray")));
        assert_eq!(m.bubble(PROBLEM_FOR + 0.1), None);
        m.note("brain: no key (missing_key)", 10.0);
        assert_eq!(m.bubble(10.1).map(|t| t.0), Some("No API key set"));
        m.note("task done: a", 20.0);
        assert_eq!(m.bubble(20.1), None);
        m.set_base(Base::Lost, 30.0);
        assert_eq!(m.bubble(99.0), Some(MIC_GONE));
        assert_eq!(trouble("new_code", "odd").0, "Something went wrong");
    }

    #[test]
    fn the_bubble_sits_beside_buddy_on_the_side_away_from_the_pointer() {
        let screen = [0, 0, 1920, 1080];
        assert!(!bubble_on_left(114, 100, 90, 200, screen));
        assert!(bubble_on_left(1700, 1680, 90, 200, screen), "no room on the right");
        assert!(
            bubble_on_left(1796, 1900, 90, 200, screen),
            "Buddy is left of the pointer"
        );
        let buddy = draw(Look::Problem, 0.0, 0.0, 1.0);
        for on_left in [false, true] {
            let bubble = draw_bubble(MIC_GONE, &Blocks, 1.0, on_left);
            let both = beside(&buddy, &bubble, on_left);
            assert_eq!((both.w, both.h), (buddy.w + bubble.w, buddy.h));
            let body_x = if on_left { bubble.w + 45 } else { 45 };
            assert_eq!(both.px[30 * both.w + body_x], 0xFFFF_B4A8);
            assert!(count(&both, 0xFFFF_E4DF) > 1000, "the card");
        }
    }

    #[test]
    fn it_blinks_squishes_and_scales() {
        let eyes_open = draw(Look::Idle, 0.0, 0.0, 1.0);
        let blink = draw(Look::Idle, 0.0, 3.1, 1.0);
        assert_eq!(blink.px[55 * 90 + 35], P_LAVENDER);
        assert_eq!(eyes_open.px[55 * 90 + 35], 0xFF2C_2150);
        assert_ne!(draw(Look::Idle, 0.0, 0.45, 1.0).px, eyes_open.px);
        let big = draw(Look::Idle, 0.0, 0.0, 1.5);
        assert_eq!((big.w, big.h), (135, 138));
    }

    #[test]
    fn it_sits_below_right_of_the_pointer_and_flips_at_the_edges() {
        let screen = [0, 0, 1920, 1080];
        assert_eq!(place((100, 100), (90, 92), screen, 1.0), (114, 116));
        assert_eq!(place((1900, 1070), (90, 92), screen, 1.0), (1796, 962));
        // A monitor left of the main one.
        assert_eq!(place((-1900, 10), (90, 92), [-1920, 0, 0, 1080], 1.0), (-1886, 26));
    }

    #[test]
    fn recordings_are_off_unless_asked_for_exactly() {
        assert!(!in_recordings(None));
        assert!(!in_recordings(Some("".as_ref())));
        assert!(!in_recordings(Some("0".as_ref())));
        assert!(in_recordings(Some("1".as_ref())));
    }
}
