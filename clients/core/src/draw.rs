//! Draw lines: shapes, ink and the answer card on the client's overlay.
//!
//! The brain sends them as ordinary `computer.commands` lines (the grammar of
//! `protocol/lookpa-protocol.v1.json` `x-draw`, same as `src/lookpa/draw.py`)
//! to clients whose `session.create` capabilities include `draw`. They never
//! post input and are acknowledged with `observed.via = overlay` in every
//! mode, Guide included.
//!
//! This file is the OS-neutral part: parse a line, map it from frame pixels to
//! global points ([`Mapping`]) and hand an [`Op`] to the [`Overlay`] backend.
//! Pen and marker ink is drawn at once (the macOS client paces it).

use crate::lines;
use crate::plan::Mapping;

pub const MAX_LABEL: usize = 120;
pub const MAX_CARD: usize = 600;
pub const MAX_ANSWER: usize = 4000;
pub const MAX_STROKE_POINTS: usize = 48;
pub const MAX_INK_MOVES: usize = 64;
pub const MAX_STEP: i64 = 99;
pub const MAX_WIDTH: i64 = 24;
pub const DEFAULT_WIDTH: f64 = 4.0;
pub const BLUE: u32 = 0x4285_FFFF;
const MARKER_YELLOW: u32 = 0xFFD6_0A99;

/// The verbs (and aliases) that are drawing, not input.
const VERBS: [&str; 22] = [
    "box",
    "highlight",
    "circle",
    "ellipse",
    "line",
    "arrow",
    "stroke",
    "step",
    "label",
    "card",
    "text",
    "pen",
    "marker",
    "erase",
    "answer",
    "clear",
    "rect",
    "rectangle",
    "oval",
    "polyline",
    "highlighter",
    "badge",
];
const ALIASES: [(&str, &str); 7] = [
    ("rect", "box"),
    ("rectangle", "box"),
    ("oval", "ellipse"),
    ("polyline", "stroke"),
    ("highlighter", "marker"),
    ("badge", "step"),
    ("eraser", "erase"),
];

const COLORS: [(&str, u32); 15] = [
    ("red", 0xFF3B_30FF),
    ("orange", 0xFF95_00FF),
    ("yellow", 0xFFCC_00FF),
    ("green", 0x34C7_59FF),
    ("mint", 0x00C7_BEFF),
    ("teal", 0x30B0_C7FF),
    ("cyan", 0x32AD_E6FF),
    ("blue", 0x007A_FFFF),
    ("indigo", 0x5856_D6FF),
    ("purple", 0xAF52_DEFF),
    ("pink", 0xFF2D_55FF),
    ("brown", 0xA284_5EFF),
    ("gray", 0x8E8E_93FF),
    ("white", 0xFFFF_FFFF),
    ("black", 0x0000_00FF),
];

/// The first word of a line names a drawing verb.
pub fn is_draw_line(line: &str) -> bool {
    let line = line.trim();
    let end = line
        .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
        .unwrap_or(line.len());
    let word = line[..end].to_ascii_lowercase();
    let rest = line[end..].trim_start();
    // `eraser`/`callout` are accepted aliases; `text` and `line` are drawing
    // verbs only when something follows (a bare word is prose, not a line).
    let known = VERBS.contains(&word.as_str()) || matches!(word.as_str(), "eraser" | "callout");
    known && (word == "clear" || !rest.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

pub type Pt = (f64, f64);

/// A shape in global points (the same space as [`Mapping::region`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Box {
        rect: Rect,
        label: Option<String>,
    },
    Ellipse {
        rect: Rect,
        label: Option<String>,
    },
    Line {
        a: Pt,
        b: Pt,
    },
    Arrow {
        a: Pt,
        b: Pt,
        label: Option<String>,
        straight: bool,
    },
    Stroke {
        pts: Vec<Pt>,
    },
    Step {
        n: u32,
        at: Pt,
        label: Option<String>,
    },
    Label {
        at: Pt,
        text: String,
    },
    Card {
        at: Pt,
        text: String,
    },
    Text {
        at: Pt,
        text: String,
    },
    Ink {
        pts: Vec<Pt>,
        wide: bool,
    },
    Answer {
        at: Pt,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    pub id: Option<String>,
    pub keep: bool,
    /// 0xRRGGBBAA.
    pub color: u32,
    pub width: f64,
    pub shape: Shape,
}

impl Drawing {
    /// Where the drawing can put ink, generously (text is measured when drawn).
    pub fn bounds(&self) -> Rect {
        let pad = self.width + 24.0;
        let around = |a: Pt, w: f64, h: f64| Rect::new(a.0 - pad, a.1 - pad, w + 2.0 * pad, h + 2.0 * pad);
        let of_points = |pts: &[Pt]| {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in pts {
                x0 = x0.min(p.0);
                y0 = y0.min(p.1);
                x1 = x1.max(p.0);
                y1 = y1.max(p.1);
            }
            Rect::new(x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad)
        };
        match &self.shape {
            Shape::Box { rect, .. } | Shape::Ellipse { rect, .. } => Rect::new(
                rect.x - pad,
                rect.y - pad,
                rect.w + 2.0 * pad,
                rect.h + 2.0 * pad + 40.0,
            ),
            Shape::Line { a, b } => of_points(&[*a, *b]),
            Shape::Arrow { a, b, .. } => {
                let r = of_points(&[*a, *b]);
                Rect::new(r.x - 100.0, r.y - 100.0, r.w + 400.0, r.h + 240.0)
            }
            Shape::Stroke { pts } | Shape::Ink { pts, .. } => of_points(pts),
            Shape::Step { at, .. } => around(*at, 420.0, 40.0),
            Shape::Label { at, .. } | Shape::Text { at, .. } => around(*at, 900.0, 60.0),
            Shape::Card { at, .. } => around(*at, 560.0, 420.0),
            Shape::Answer { at, .. } => around(*at, 560.0, 900.0),
        }
    }
}

/// What the overlay is asked to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Add(Drawing),
    EraseId(String),
    EraseRect(Rect),
    /// Every drawing, kept ones too.
    Clear,
    /// The next step: what faded on its own goes, kept drawings stay.
    ClearUnkept,
    /// Guide: every drawing, kept ones too, now stays `scene::GUIDE_STAY_S`
    /// more, then fades.
    Linger,
}

/// The overlay backend. It owns the drawings' lifetime (expiry, limits).
pub trait Overlay {
    /// Show or remove drawings. `draw_limit` and similar come back as the
    /// error text the brain reads (`draw_limit: ...`).
    fn apply(&mut self, op: Op) -> Result<(), String>;
    /// A task is running: the on-screen Stop button shows (or goes away).
    fn set_busy(&mut self, busy: bool);
}

// ------------------------------------------------------------------ parsing

/// A parsed draw line, still in frame pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub verb: String,
    pub nums: Vec<i64>,
    pub element: Option<u32>,
    pub n: Option<u32>,
    pub text: Option<String>,
    pub id: Option<String>,
    pub keep: bool,
    pub color: Option<u32>,
    pub width: Option<f64>,
    pub straight: bool,
}

fn tokens(rest: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = rest.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        if c.is_whitespace() || c == ',' {
            chars.next();
        } else if c == '"' || c == '\'' {
            chars.next();
            let mut escaped = false;
            let mut end = None;
            for (j, d) in chars.by_ref() {
                if !escaped && d == c {
                    end = Some(j);
                    break;
                }
                escaped = !escaped && d == '\\';
            }
            let end = end.ok_or("unterminated quoted string")?;
            out.push(rest[i..=end].to_string());
        } else {
            let mut end = rest.len();
            while let Some(&(j, d)) = chars.peek() {
                if d.is_whitespace() || d == ',' || d == '"' || d == '\'' {
                    end = j;
                    break;
                }
                chars.next();
            }
            out.push(rest[i..end].to_string());
        }
    }
    Ok(out)
}

fn quoted(t: &str) -> bool {
    t.len() >= 2 && t.starts_with(['"', '\'']) && t.chars().next() == t.chars().last()
}

fn number(t: &str) -> Option<i64> {
    let u = t.strip_prefix('-').unwrap_or(t);
    let (whole, part) = u.split_once('.').unwrap_or((u, "0"));
    if [whole, part]
        .iter()
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let v = t.parse::<f64>().ok()?;
    (i32::MIN as f64..=i32::MAX as f64)
        .contains(&v)
        .then(|| v.round_ties_even() as i64)
}

fn element_ref(t: &str) -> Option<u32> {
    let d = t.strip_prefix('#')?;
    d.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| d.parse().ok())
        .flatten()
        .filter(|n| (1..=999_999).contains(n))
}

/// Text that asks for a credential: LookPa never asks on screen.
pub fn asks_for_secret(text: &str) -> bool {
    const ASKS: [&str; 16] = [
        "enter", "type", "give", "send", "share", "tell", "provide", "paste", "input", "write", "re-enter", "reenter",
        "confirm", "submit", "say", "read out",
    ];
    const SECRETS: [&str; 7] = [
        "password",
        "passcode",
        "passphrase",
        "verification code",
        "security code",
        "one-time code",
        "2fa code",
    ];
    let t = text.to_lowercase();
    let word = |s: &str, at: usize| {
        let before = t[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = t[at + s.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        before && after
    };
    SECRETS
        .iter()
        .chain(["pin", "login code", "sms code", "authentication code"].iter())
        .flat_map(|s| t.match_indices(s).filter(move |(i, _)| word(s, *i)).map(|(i, _)| i))
        .any(|at| {
            let from = t[..at].char_indices().rev().nth(40).map_or(0, |(i, _)| i);
            let window = &t[from..at];
            ASKS.iter()
                .any(|a| window.match_indices(a).any(|(i, _)| word_in(window, a, i)))
        })
}

fn word_in(s: &str, w: &str, at: usize) -> bool {
    s[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric())
        && s[at + w.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric())
}

/// Markdown links become their text: nothing on the overlay opens a page.
fn strip_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let tail = &rest[open + 1..];
        if let Some(close) = tail.find("](")
            && !tail[..close].contains(['\n', ']'])
            && let Some(end) = tail[close + 2..].find(')')
            && !tail[close + 2..close + 2 + end].contains('\n')
        {
            out.push_str(&rest[..open]);
            out.push_str(&tail[..close]);
            rest = &tail[close + 2 + end + 1..];
            continue;
        }
        out.push_str(&rest[..=open]);
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn text_of(raw: &str, verb: &str) -> Result<String, String> {
    let text = lines::unquote(raw)?;
    let text = if matches!(verb, "card" | "answer") {
        let limit = if verb == "card" { MAX_CARD } else { MAX_ANSWER };
        let t = text.trim().to_string();
        if t.is_empty() {
            return Err(format!("{verb} needs text"));
        }
        if t.chars().count() > limit {
            return Err(format!("{verb} text longer than {limit} chars"));
        }
        if t.chars().any(|c| !(!c.is_control() || c == '\n' || c == '\t')) {
            return Err(format!("{verb} text has control characters"));
        }
        strip_links(&t)
    } else {
        let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if t.is_empty() && matches!(verb, "label" | "text") {
            return Err(format!("{verb} needs text"));
        }
        if t.chars().count() > MAX_LABEL || t.chars().any(char::is_control) {
            return Err(format!("{verb} text must be 1-{MAX_LABEL} printable chars on one line"));
        }
        t
    };
    if asks_for_secret(&text) {
        return Err(format!(
            "{verb} text asks for a password or code: LookPa never asks for one on screen"
        ));
    }
    Ok(text)
}

fn color_of(c: &str) -> Result<u32, String> {
    let lower = c.to_ascii_lowercase();
    if let Some((_, v)) = COLORS.iter().find(|(n, _)| *n == lower) {
        return Ok(*v);
    }
    if let Some(hex) = c.strip_prefix('#')
        && matches!(hex.len(), 6 | 8)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let v = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
        let rgba = if hex.len() == 6 { (v << 8) | 0xFF } else { v };
        if rgba & 0xFF < 0x40 {
            return Err(format!("color {c:?} is nearly invisible: alpha at least 40"));
        }
        return Ok(rgba);
    }
    Err(format!("unknown color {c:?}: use a name (red, blue, ...) or #RRGGBB"))
}

fn is_id(s: &str) -> bool {
    (1..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn canonical(word: &str) -> String {
    let w = word.to_ascii_lowercase();
    ALIASES
        .iter()
        .find(|(a, _)| *a == w)
        .map_or(if w == "callout" { "card".into() } else { w }, |(_, c)| {
            (*c).to_string()
        })
}

/// Numbers a verb needs before its text; None: not fixed.
fn number_count(verb: &str) -> Option<usize> {
    Some(match verb {
        "box" | "highlight" | "ellipse" | "line" | "arrow" => 4,
        "circle" => 3,
        "label" | "card" | "text" | "step" => 2,
        _ => return None,
    })
}

pub fn parse(line: &str) -> Result<Parsed, String> {
    let line = line.trim();
    let end = line
        .find(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
        .unwrap_or(line.len());
    let verb = canonical(&line[..end]);
    let rest = line[end..].trim();
    let rest = if verb == "answer" {
        rest.strip_prefix(':').unwrap_or(rest).trim()
    } else {
        rest
    };
    let mut p = Parsed {
        verb: verb.clone(),
        nums: Vec::new(),
        element: None,
        n: None,
        text: None,
        id: None,
        keep: false,
        color: None,
        width: None,
        straight: false,
    };
    if verb == "clear" {
        return if rest.is_empty() {
            Ok(p)
        } else {
            Err("clear takes nothing".into())
        };
    }
    let mut toks = tokens(rest)?;
    // `answer The menu is at the top`: the rest is the text.
    if verb == "answer"
        && toks
            .first()
            .is_some_and(|t| !quoted(t) && number(t).is_none() && element_ref(t).is_none())
    {
        toks = vec![format!("\"{}\"", rest.replace('\\', "\\\\").replace('"', "\\\""))];
    }
    let mut i = 0;
    if verb == "step" {
        let k = toks.first().and_then(|t| number(t)).ok_or("step needs K X Y or K #N")?;
        if !(1..=MAX_STEP).contains(&k) {
            return Err(format!("step number must be 1-{MAX_STEP}"));
        }
        p.n = Some(k as u32);
        i = 1;
    }
    if let Some(n) = toks.get(i).and_then(|t| element_ref(t)) {
        if !matches!(
            verb.as_str(),
            "box" | "highlight" | "circle" | "ellipse" | "arrow" | "step" | "label" | "card" | "answer"
        ) {
            return Err(format!("{verb} takes coordinates, not #N"));
        }
        p.element = Some(n);
        i += 1;
    } else {
        while let Some(v) = toks.get(i).and_then(|t| number(t)) {
            p.nums.push(v);
            i += 1;
        }
    }
    if toks.get(i).is_some_and(|t| quoted(t)) {
        if !matches!(
            verb.as_str(),
            "box" | "highlight" | "circle" | "ellipse" | "arrow" | "step" | "label" | "card" | "text" | "answer"
        ) {
            return Err(format!("{verb} takes no text"));
        }
        p.text = Some(text_of(&toks[i], &verb)?);
        i += 1;
    }
    for o in &toks[i..] {
        let (key, value) = o.split_once('=').map_or((o.as_str(), None), |(k, v)| (k, Some(v)));
        let key = key.to_ascii_lowercase();
        match (key.as_str(), value) {
            (_, None) if o.starts_with('@') => {
                if !is_id(&o[1..]) {
                    return Err(format!("bad id {o:?}: 1-24 letters, digits, - or _"));
                }
                p.id = Some(o[1..].to_string());
            }
            ("id", Some(v)) => {
                if !is_id(v) {
                    return Err(format!("bad id {o:?}: 1-24 letters, digits, - or _"));
                }
                p.id = Some(v.to_string());
            }
            ("keep", None) => p.keep = true,
            ("straight", None) if verb == "arrow" => p.straight = true,
            ("color" | "colour", Some(v)) => p.color = Some(color_of(v)?),
            (name, None) if COLORS.iter().any(|(c, _)| *c == name) => p.color = Some(color_of(name)?),
            ("width", Some(v)) => match number(v) {
                Some(w) if (1..=MAX_WIDTH).contains(&w) => p.width = Some(w as f64),
                _ => return Err(format!("width must be 1-{MAX_WIDTH}")),
            },
            // The ink pace and SF Symbol icons are macOS details: accepted, not used.
            ("speed" | "icon", Some(_)) => {}
            _ => return Err(format!("unknown {verb} option {o:?}")),
        }
    }
    if matches!(verb.as_str(), "label" | "card" | "text" | "answer") && p.text.is_none() {
        return Err(format!("{verb} needs text"));
    }
    if p.element.is_none() {
        let n = p.nums.len();
        let ok = match verb.as_str() {
            "stroke" => n % 2 == 0 && (4..=2 * MAX_STROKE_POINTS).contains(&n),
            "pen" | "marker" => n % 2 == 0 && (4..=2 + 2 * MAX_INK_MOVES).contains(&n),
            "erase" => (n == 4 && p.id.is_none()) || (n == 0 && p.id.is_some()),
            "answer" => n == 0 || n == 2,
            v => number_count(v).is_none_or(|c| c == n),
        };
        if !ok {
            return Err(format!("{verb}: wrong number of coordinates"));
        }
    }
    Ok(p)
}

// ------------------------------------------------------------------ geometry

impl Mapping {
    /// A rectangle of the frame (corner and size in pixels) in global points.
    pub fn rect_to_global(&self, x: i64, y: i64, w: i64, h: i64) -> Result<Rect, String> {
        let [fw, fh] = self.frame;
        if x < 0
            || y < 0
            || w <= 0
            || h <= 0
            || x >= fw as i64
            || y >= fh as i64
            || x + w > fw as i64
            || y + h > fh as i64
        {
            return Err("bad_command: box outside the frame".into());
        }
        let (sx, sy) = (self.region[2] / fw as f64, self.region[3] / fh as f64);
        Ok(Rect::new(
            self.region[0] + x as f64 * sx,
            self.region[1] + y as f64 * sy,
            w as f64 * sx,
            h as f64 * sy,
        ))
    }
}

/// The scale from frame pixels to global points (for radii and offsets).
fn scale(m: &Mapping) -> f64 {
    (m.region[2] / m.frame[0] as f64).min(m.region[3] / m.frame[1] as f64)
}

/// Where an element's frame rectangle is, looked up by the client.
pub type Elements<'a> = &'a dyn Fn(u32) -> Option<[i64; 4]>;

fn clamp_in(m: &Mapping, p: Pt) -> Pt {
    (
        p.0.clamp(m.region[0], m.region[0] + m.region[2]),
        p.1.clamp(m.region[1], m.region[1] + m.region[3]),
    )
}

impl Parsed {
    /// Frame pixels to global points: the [`Op`] the overlay is asked for.
    pub fn into_op(self, m: &Mapping, elements: Elements) -> Result<Op, String> {
        let (verb, n) = (self.verb.as_str(), self.nums.len());
        match verb {
            "clear" => return Ok(Op::Clear),
            "erase" if n == 0 => return Ok(Op::EraseId(self.id.clone().unwrap_or_default())),
            "erase" => {
                return Ok(Op::EraseRect(m.rect_to_global(
                    self.nums[0],
                    self.nums[1],
                    self.nums[2],
                    self.nums[3],
                )?));
            }
            _ => {}
        }
        let pt = |i: usize| m.to_global(self.nums[i], self.nums[i + 1]);
        let s = scale(m);
        let label = self.text.clone();
        let text = || self.text.clone().unwrap_or_default();
        let el = match self.element {
            Some(e) => {
                let [x, y, w, h] = elements(e).ok_or(format!("bad_command: no element #{e} in the table"))?;
                Some(m.rect_to_global(x.max(0), y.max(0), w.max(1), h.max(1))?)
            }
            None => None,
        };
        let shape = match (verb, el) {
            ("box" | "highlight", Some(rect)) => Shape::Box { rect, label },
            ("box" | "highlight", None) => Shape::Box {
                rect: m.rect_to_global(self.nums[0], self.nums[1], self.nums[2], self.nums[3])?,
                label,
            },
            ("ellipse", Some(rect)) => Shape::Ellipse { rect, label },
            ("ellipse", None) => Shape::Ellipse {
                rect: m.rect_to_global(self.nums[0], self.nums[1], self.nums[2], self.nums[3])?,
                label,
            },
            ("circle", Some(r)) => Shape::Ellipse { rect: r, label },
            ("circle", None) => {
                let (cx, cy) = pt(0)?;
                let r = self.nums[2].max(1) as f64 * s;
                Shape::Ellipse {
                    rect: Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r),
                    label,
                }
            }
            ("line", _) => Shape::Line { a: pt(0)?, b: pt(2)? },
            ("arrow", None) => Shape::Arrow {
                a: pt(0)?,
                b: pt(2)?,
                label,
                straight: self.straight,
            },
            ("arrow", Some(r)) => {
                // Pointing at the element from the upper left, or from below near the top edge.
                let above = r.y - 90.0 * s >= m.region[1];
                let b = (r.x + r.w / 2.0, if above { r.y } else { r.y + r.h });
                let a = clamp_in(
                    m,
                    (b.0 - 100.0 * s, if above { b.1 - 80.0 * s } else { b.1 + 80.0 * s }),
                );
                Shape::Arrow {
                    a,
                    b,
                    label,
                    straight: self.straight,
                }
            }
            ("stroke", _) => Shape::Stroke {
                pts: self
                    .points()?
                    .into_iter()
                    .map(|p| m.to_global(p.0, p.1))
                    .collect::<Result<_, _>>()?,
            },
            ("pen" | "marker", _) => {
                let mut at = (self.nums[0], self.nums[1]);
                let mut pts = vec![m.to_global(at.0, at.1)?];
                for d in self.nums[2..].chunks(2) {
                    // Ink may leave the frame by a move; it is held to the frame edge.
                    at = (
                        (at.0 + d[0]).clamp(0, m.frame[0] as i64 - 1),
                        (at.1 + d[1]).clamp(0, m.frame[1] as i64 - 1),
                    );
                    pts.push(m.to_global(at.0, at.1)?);
                }
                Shape::Ink {
                    pts,
                    wide: verb == "marker",
                }
            }
            ("step", e) => Shape::Step {
                n: self.n.unwrap_or(1),
                at: match e {
                    Some(r) => (r.x, r.y),
                    None => pt(0)?,
                },
                label,
            },
            ("label", Some(r)) => Shape::Label {
                at: (r.x, (r.y - 30.0 * s).max(m.region[1])),
                text: text(),
            },
            ("label", None) => Shape::Label {
                at: pt(0)?,
                text: text(),
            },
            ("card", Some(r)) => Shape::Card {
                at: (r.x, r.y + r.h + 10.0 * s),
                text: text(),
            },
            ("card", None) => Shape::Card {
                at: pt(0)?,
                text: text(),
            },
            ("text", _) => Shape::Text {
                at: pt(0)?,
                text: text(),
            },
            ("answer", Some(r)) => Shape::Answer {
                at: (r.x, r.y + r.h + 10.0 * s),
                text: text(),
            },
            ("answer", None) if n == 2 => Shape::Answer {
                at: pt(0)?,
                text: text(),
            },
            ("answer", None) => Shape::Answer {
                at: (m.region[0] + m.region[2] / 2.0 - 210.0, m.region[1] + 48.0),
                text: text(),
            },
            _ => return Err(format!("bad_command: cannot draw {verb}")),
        };
        let default_color = match &shape {
            Shape::Ink { wide: true, .. } => MARKER_YELLOW,
            _ => BLUE,
        };
        let width = self.width.unwrap_or(match &shape {
            Shape::Ink { wide: true, .. } => 18.0,
            _ => DEFAULT_WIDTH,
        });
        Ok(Op::Add(Drawing {
            id: self.id,
            keep: self.keep,
            color: self.color.unwrap_or(default_color),
            width,
            shape,
        }))
    }

    fn points(&self) -> Result<Vec<(i64, i64)>, String> {
        Ok(self.nums.chunks(2).map(|c| (c[0], c[1])).collect())
    }
}

/// Parse and map one draw line.
pub fn op_for(line: &str, m: &Mapping, elements: Elements) -> Result<Op, String> {
    parse(line).and_then(|p| p.into_op(m, elements)).map_err(|e| {
        if e.starts_with("bad_command") {
            e
        } else {
            format!("bad_command: {e}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1280x720 frame of the second monitor: 2560x1440 physical pixels at
    /// x = -2560 (left of the primary), so global coordinates are negative.
    fn left_monitor() -> Mapping {
        Mapping {
            region: [-2560.0, 0.0, 2560.0, 1440.0],
            frame: [1280, 720],
        }
    }
    fn none() -> impl Fn(u32) -> Option<[i64; 4]> {
        |_| None
    }

    fn add(op: Op) -> Drawing {
        match op {
            Op::Add(d) => d,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn draw_verbs_are_told_from_input_and_prose() {
        for l in [
            "box 1 2 3 4",
            "Circle 5 5 9",
            "clear",
            "answer \"hi\"",
            "callout 1 1 \"x\"",
            "eraser @a",
        ] {
            assert!(is_draw_line(l), "{l}");
        }
        for l in [
            "click 1 2",
            "point 3 4",
            "say \"hi\"",
            "type \"box 1 2 3 4\"",
            "text",
            "line",
            "",
        ] {
            assert!(!is_draw_line(l), "{l}");
        }
    }

    #[test]
    fn a_frame_point_lands_on_the_right_monitor_pixel() {
        // Frame pixel (640, 360) is the middle of the left monitor: global (-1280, 720) plus half a pixel.
        let d = add(op_for("circle 640 360 50", &left_monitor(), &none()).unwrap());
        let Shape::Ellipse { rect, .. } = d.shape else { panic!() };
        assert!((rect.x + rect.w / 2.0 - (-1279.0)).abs() < 1e-9, "{rect:?}");
        assert!((rect.y + rect.h / 2.0 - 721.0).abs() < 1e-9, "{rect:?}");
        assert!((rect.w - 200.0).abs() < 1e-9, "radius 50 frame px is 100 physical px");
    }

    #[test]
    fn a_box_scales_its_corner_and_size_and_the_edges_stay_inside_the_frame() {
        let d = add(op_for(
            "box 100 50 200 100 \"Save\" @b1 keep color=red",
            &left_monitor(),
            &none(),
        )
        .unwrap());
        assert_eq!(d.id.as_deref(), Some("b1"));
        assert!(d.keep);
        assert_eq!(d.color, 0xFF3B_30FF);
        let Shape::Box { rect, label } = d.shape else { panic!() };
        assert_eq!(rect, Rect::new(-2560.0 + 200.0, 100.0, 400.0, 200.0));
        assert_eq!(label.as_deref(), Some("Save"));
        let err = op_for("box 1200 50 200 100", &left_monitor(), &none()).unwrap_err();
        assert!(err.starts_with("bad_command"), "{err}");
        assert!(op_for("box 10 10 0 5", &left_monitor(), &none()).is_err());
        assert!(
            op_for("circle 1280 5 4", &left_monitor(), &none()).is_err(),
            "x is outside the frame"
        );
    }

    #[test]
    fn element_lines_draw_on_the_element_frame() {
        let table = |n: u32| (n == 3).then_some([200, 100, 80, 40]);
        let d = add(op_for("box #3 \"here\"", &left_monitor(), &table).unwrap());
        let Shape::Box { rect, .. } = d.shape else { panic!() };
        assert_eq!(rect, Rect::new(-2160.0, 200.0, 160.0, 80.0));
        assert!(
            op_for("box #4", &left_monitor(), &table)
                .unwrap_err()
                .contains("no element #4")
        );
        assert!(op_for("line #3", &left_monitor(), &table).is_err());
    }

    #[test]
    fn steps_text_and_ink_parse() {
        let m = Mapping {
            region: [0.0, 0.0, 1000.0, 500.0],
            frame: [1000, 500],
        };
        let d = add(op_for("step 2 10 20 \"Click Start\"", &m, &none()).unwrap());
        assert!(matches!(d.shape, Shape::Step { n: 2, at, .. } if at == (10.5, 20.5)));
        assert!(op_for("step 100 1 1", &m, &none()).is_err());
        let d = add(op_for("marker 10 10 50 0 0 30", &m, &none()).unwrap());
        let Shape::Ink { pts, wide } = d.shape else { panic!() };
        assert!(wide);
        assert_eq!(pts.len(), 3);
        assert_eq!(pts[2], (60.5, 40.5));
        assert!(op_for("stroke 1 1 2", &m, &none()).is_err(), "odd coordinate count");
        let d = add(op_for("answer The menu is in the top bar.", &m, &none()).unwrap());
        assert!(matches!(d.shape, Shape::Answer { text, .. } if text == "The menu is in the top bar."));
        assert_eq!(op_for("clear", &m, &none()).unwrap(), Op::Clear);
        assert_eq!(op_for("erase @b1", &m, &none()).unwrap(), Op::EraseId("b1".into()));
        assert!(matches!(
            op_for("erase 0 0 10 10", &m, &none()).unwrap(),
            Op::EraseRect(_)
        ));
    }

    #[test]
    fn bad_lines_are_refused_with_a_reason() {
        let m = left_monitor();
        for l in [
            "box 1 2 3",
            "box 1 2 3 4 color=nope",
            "box 1 2 3 4 width=99",
            "label 5 5",
            "label 5 5 \"unterminated",
            "box 1 2 3 4 @bad/id",
            "box 1 2 3 4 color=#ff000010",
        ] {
            assert!(op_for(l, &m, &none()).is_err(), "{l}");
        }
        let e = op_for("card 5 5 \"Please enter your password here\"", &m, &none()).unwrap_err();
        assert!(e.contains("never asks"), "{e}");
        assert!(op_for("card 5 5 \"Your password manager is open\"", &m, &none()).is_ok());
        assert!(op_for("label 5 5 \"Type your PIN\"", &m, &none()).is_err());
        assert!(op_for("label 5 5 \"Pinned tabs\"", &m, &none()).is_ok());
    }

    #[test]
    fn links_in_cards_become_their_text() {
        assert_eq!(
            strip_links("see [the docs](https://x.example/a) now [not a link]"),
            "see the docs now [not a link]"
        );
    }
}
