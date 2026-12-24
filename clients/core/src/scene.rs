//! What is on the overlay: the drawings, their expiry and their limits, with
//! time passed in so every rule is testable without a clock or a screen.
//! Also where a global point falls among the monitors.

use crate::draw::{Drawing, Op, Rect};

/// A drawing that is not kept fades after this long.
pub const FADE_AFTER_S: f64 = 6.0;
/// Guide's drawings are the answer: they stay this long after the last one, so
/// there is time to read them and find the place.
pub const GUIDE_STAY_S: f64 = 30.0;
/// It fades out over the last part of that time.
pub const FADE_OUT_S: f64 = 0.6;
pub const MAX_ON_SCREEN: usize = 24;
pub const MAX_KEPT: usize = 8;

#[derive(Debug, Clone)]
pub struct Item {
    pub drawing: Drawing,
    pub born: f64,
    /// Seconds on screen from `born`, unless kept.
    pub stay: f64,
}

impl Item {
    /// 1.0 while shown, down to 0.0 as it fades; kept drawings stay at 1.0.
    pub fn alpha(&self, now: f64) -> f64 {
        if self.drawing.keep {
            return 1.0;
        }
        let left = self.stay - (now - self.born);
        (left / FADE_OUT_S).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    items: Vec<Item>,
}

impl Scene {
    pub fn items(&self) -> &[Item] {
        &self.items
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Apply one operation. True when something on screen changed.
    pub fn apply(&mut self, op: Op, now: f64) -> Result<bool, String> {
        let before = self.items.len();
        match op {
            Op::Clear => self.items.clear(),
            Op::ClearUnkept => self.items.retain(|i| i.drawing.keep),
            Op::Linger => {
                for i in &mut self.items {
                    i.drawing.keep = false;
                    i.born = now;
                    i.stay = GUIDE_STAY_S;
                }
                return Ok(before > 0);
            }
            Op::EraseId(id) => self.items.retain(|i| i.drawing.id.as_deref() != Some(&id)),
            Op::EraseRect(r) => self.items.retain(|i| !r.intersects(&i.drawing.bounds())),
            Op::Add(d) => {
                // The same id replaces the drawing.
                self.items.retain(|i| d.id.is_none() || i.drawing.id != d.id);
                let kept = self.items.iter().filter(|i| i.drawing.keep).count();
                if d.keep && kept >= MAX_KEPT {
                    return Err(format!("draw_limit: at most {MAX_KEPT} kept drawings; erase one first"));
                }
                if self.items.len() >= MAX_ON_SCREEN {
                    // The oldest one that is not kept fades first.
                    let Some(oldest) = self.items.iter().position(|i| !i.drawing.keep) else {
                        return Err(format!("draw_limit: at most {MAX_ON_SCREEN} drawings on screen"));
                    };
                    self.items.remove(oldest);
                }
                self.items.push(Item {
                    drawing: d,
                    born: now,
                    stay: FADE_AFTER_S,
                });
                return Ok(true);
            }
        }
        Ok(self.items.len() != before)
    }

    /// Drop what has faded. True when something went.
    pub fn expire(&mut self, now: f64) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.drawing.keep || now - i.born < i.stay);
        self.items.len() != before
    }

    /// Something is in its fade-out, so the picture changes without an op.
    pub fn fading(&self, now: f64) -> bool {
        self.items
            .iter()
            .any(|i| !i.drawing.keep && now - i.born >= i.stay - FADE_OUT_S)
    }
}

/// The monitor a global point is on, and the point in that monitor's pixels.
/// `monitors` are `[x, y, w, h]` rectangles in global points (negative
/// origins are normal: a monitor left of or above the primary one).
pub fn locate(monitors: &[Rect], x: f64, y: f64) -> Option<(usize, (f64, f64))> {
    monitors
        .iter()
        .position(|m| m.contains(x, y))
        .map(|i| (i, (x - monitors[i].x, y - monitors[i].y)))
}

/// The monitors a drawing may touch.
pub fn monitors_of(d: &Drawing, monitors: &[Rect]) -> Vec<usize> {
    let b = d.bounds();
    (0..monitors.len()).filter(|&i| monitors[i].intersects(&b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::{BLUE, Shape};

    fn boxed(id: Option<&str>, keep: bool, x: f64) -> Drawing {
        Drawing {
            id: id.map(Into::into),
            keep,
            color: BLUE,
            width: 4.0,
            shape: Shape::Box {
                rect: Rect::new(x, 10.0, 50.0, 20.0),
                label: None,
            },
        }
    }

    #[test]
    fn a_drawing_fades_after_six_seconds_and_a_kept_one_does_not() {
        let mut s = Scene::default();
        s.apply(Op::Add(boxed(Some("a"), false, 0.0)), 0.0).unwrap();
        s.apply(Op::Add(boxed(Some("k"), true, 100.0)), 0.0).unwrap();
        assert!(!s.expire(5.9));
        assert!(s.items()[0].alpha(5.9) < 0.5 && s.items()[0].alpha(5.0) == 1.0);
        assert!(s.fading(5.5) && !s.fading(1.0));
        assert!(s.expire(6.0), "the fading one goes");
        assert_eq!(s.items().len(), 1);
        assert!(!s.expire(1.0e6), "a kept drawing stays");
        assert_eq!(s.items()[0].alpha(1.0e6), 1.0);
    }

    #[test]
    fn guide_drawings_stay_thirty_seconds_after_the_last_one_then_fade() {
        let mut s = Scene::default();
        assert!(!s.apply(Op::Linger, 0.0).unwrap(), "nothing to keep up");
        s.apply(Op::Add(boxed(None, false, 0.0)), 0.0).unwrap();
        s.apply(Op::Linger, 0.0).unwrap();
        s.apply(Op::Add(boxed(None, true, 100.0)), 10.0).unwrap();
        s.apply(Op::Linger, 10.0).unwrap();
        assert!(
            !s.expire(39.9) && s.items().len() == 2,
            "the first step waits for the last"
        );
        assert!(s.items()[0].alpha(39.0) == 1.0 && s.fading(39.5));
        assert!(s.expire(40.0) && s.is_empty(), "nothing is left on screen for good");
    }

    #[test]
    fn the_next_step_clears_what_fades_but_not_kept_drawings_and_stop_clears_all() {
        let mut s = Scene::default();
        s.apply(Op::Add(boxed(None, false, 0.0)), 0.0).unwrap();
        s.apply(Op::Add(boxed(None, true, 100.0)), 0.0).unwrap();
        assert!(s.apply(Op::ClearUnkept, 1.0).unwrap());
        assert_eq!(s.items().len(), 1);
        assert!(s.apply(Op::Clear, 1.0).unwrap());
        assert!(s.is_empty());
        assert!(!s.apply(Op::Clear, 1.0).unwrap(), "nothing changed");
    }

    #[test]
    fn the_same_id_replaces_and_erase_removes() {
        let mut s = Scene::default();
        s.apply(Op::Add(boxed(Some("a"), false, 0.0)), 0.0).unwrap();
        s.apply(Op::Add(boxed(Some("a"), false, 300.0)), 1.0).unwrap();
        assert_eq!(s.items().len(), 1);
        assert_eq!(s.items()[0].born, 1.0);
        s.apply(Op::Add(boxed(Some("b"), false, 900.0)), 1.0).unwrap();
        assert!(s.apply(Op::EraseId("a".into()), 2.0).unwrap());
        assert_eq!(s.items().len(), 1);
        assert!(
            s.apply(Op::EraseRect(Rect::new(880.0, 0.0, 100.0, 100.0)), 2.0)
                .unwrap()
        );
        assert!(s.is_empty());
    }

    #[test]
    fn limits_are_8_kept_and_24_on_screen() {
        let mut s = Scene::default();
        for i in 0..MAX_KEPT {
            s.apply(Op::Add(boxed(Some(&format!("k{i}")), true, i as f64)), 0.0)
                .unwrap();
        }
        let e = s.apply(Op::Add(boxed(Some("k9"), true, 0.0)), 0.0).unwrap_err();
        assert!(e.starts_with("draw_limit"), "{e}");
        for i in 0..40 {
            s.apply(Op::Add(boxed(None, false, i as f64)), i as f64).unwrap();
        }
        assert_eq!(s.items().len(), MAX_ON_SCREEN);
        assert_eq!(
            s.items().iter().filter(|i| i.drawing.keep).count(),
            MAX_KEPT,
            "the oldest unkept ones went, not the kept ones"
        );
        let mut full = Scene::default();
        for i in 0..MAX_KEPT {
            full.apply(Op::Add(boxed(Some(&format!("k{i}")), true, 0.0)), 0.0)
                .unwrap();
        }
        for i in 0..(MAX_ON_SCREEN - MAX_KEPT) {
            full.apply(Op::Add(boxed(None, false, i as f64)), 0.0).unwrap();
        }
        assert_eq!(full.items().len(), MAX_ON_SCREEN);
    }

    #[test]
    fn a_point_is_found_on_its_monitor_even_left_of_the_primary_one() {
        let mons = [
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            Rect::new(-2560.0, -200.0, 2560.0, 1440.0),
            Rect::new(1920.0, 0.0, 1280.0, 720.0),
        ];
        assert_eq!(locate(&mons, 10.0, 10.0), Some((0, (10.0, 10.0))));
        assert_eq!(locate(&mons, -1280.0, 720.0), Some((1, (1280.0, 920.0))));
        assert_eq!(locate(&mons, 2000.5, 100.5), Some((2, (80.5, 100.5))));
        assert_eq!(locate(&mons, 5000.0, 5.0), None);
        let d = boxed(None, false, 1900.0); // 50 wide, straddles monitors 0 and 2
        assert_eq!(monitors_of(&d, &mons), vec![0, 2]);
    }
}
